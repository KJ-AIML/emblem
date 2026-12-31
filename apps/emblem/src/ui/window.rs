//! The window: the sidebar (tabs left: the space's name and the tabs) with the page's card beside
//! it (the toolbar of the sidebar toggle, back, forward, reload and the address pill, and the page
//! under it), or the tab strip and toolbar (tabs on top), the fold and the peek of the sidebar, the
//! width handle, and the page slot.
//! It renders `engine.snapshot()` and redraws only when the browser notifies (a command ran, a
//! web event came) or the system appearance changes.
//!
//! **Focus** (P0 findings 2 to 4). GPUI focus is always on the field or on the page slot, never
//! blurred. Each move also moves AppKit's first responder:
//! - to the field (⌘L, a click on it): `HostView::focus_gpui`;
//! - to the page (Enter, Escape, Tab, a pick): GPUI focus on the slot and `HostView::focus_page`;
//! - a click on a page makes it first responder through AppKit; `HostView::on_page_click` tells
//!   us, and a deferred task moves GPUI focus to the slot;
//! - an internal page (`emblem://…`) is a GPUI view in the slot: "to the page" is GPUI focus on
//!   the slot and `HostView::focus_gpui`, never a web view.
//!
//! **The window's parts (P3c, P6).** The titlebar is transparent: the traffic lights float over the
//! window's top-left, and GPUI draws everything else. `layout::plan` (pure) decides where the
//! sidebar, the page's card and the lights' room go from the window's size, the tab position, the
//! fold and full screen. With the tabs on the left the sidebar (`sidebar::sidebar`) holds the top
//! row that moves the window (the space's name), "+ New Tab", the pins and the tab list; the card
//! beside it is the **toolbar** (`toolbar::toolbar`: ‹ › ↻ and the address pill, with the lights'
//! room at its left end where no sidebar holds them), the notice and the bars, and the page slot
//! under them, on the card colour, with a one-point edge ring and rounded corners (`CARD_RADIUS`).
//! The whole window sits on the frame's two-stop gradient (`theme::frame_colours`), which the
//! sidebar and the frame around the card show. In Top mode the toolbar of ‹ › ↻ and the field is
//! the old one, under the tab strip, which keeps room for the lights and moves the window by its
//! empty parts (`drag_area`). GPUI cannot clip children to rounded corners at the pinned revision,
//! so the slot's own ground is rounded at its bottom corners, the card's bottom corners are cut by
//! a painted overlay, and a web view is clipped by its container's layer (`HostView::
//! set_corner_radius`, see `NATIVE_PAGE_RADIUS_ON`): its top corners are square, the toolbar being
//! the card's top.
//!
//! **Fold, peek, width.** ⌘S folds the sidebar (`BrowserState::sidebar_folded`): the toolbar stays
//! (its left end leaves the lights their room, a drag area), and a `drag_area` across the card's top
//! gap keeps the window movable. A folded sidebar comes out over the page when the pointer rests at
//! the left edge (the peek: a child window, `peek_panel`, made on the peek and closed after, its
//! machine in `peek`; it hangs under the toolbar so that the toggle and the lights stay in view),
//! or, with `PEEK_OVERLAY_ON` off, by a click on a strip at the edge. The width is dragged by a
//! handle on the sidebar's right edge (`EdgeResize`: one `window.setSidebarWidth` on release).
//!
//! **Suggestions.** Each edit runs `field.suggest` (a query, from the window); the lines go to the
//! `Suggestions` overlay, which a canvas under the address pill places right below it on every
//! frame while it has lines (so it follows a resize), kept inside the window (`panel_bounds`). Up
//! and Down choose a line, Enter or a click picks it, Escape closes it. The overlay window is closed
//! when this view is released. An edit of the pill ends, with its suggestions, whenever the selected
//! tab or space changes by any path (`WindowView::browser_changed`, the browser observer), when a
//! toolbar button is clicked (`tab_row::run`), and where the pill is not on screen (`pill_state`).

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use crate::platform::sys::{HostView, KeyAt, Overlay, Pointer, trampoline};
use emblem_blueprint::{SIDEBAR_WIDTH_DEFAULT, SIDEBAR_WIDTH_MAX, SIDEBAR_WIDTH_MIN, TabsPosition};
use emblem_domain::{BrowserState, Life};
use emblem_engine::Call;
use emblem_primitives::{SpaceId, SurfaceId, TabId, WindowId};
use gpui::{
    AnyElement, App, AppContext as _, AsyncApp, AsyncWindowContext, Background, BorderStyle,
    Bounds, ContentMask, Context, CursorStyle, Div, Entity, FocusHandle, Global, Hsla, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Rgba, ScrollHandle, ScrollStrategy,
    SharedString, Subscription, Task, TitlebarOptions, UniformListScrollHandle, WeakEntity, Window,
    WindowBounds, WindowControlArea, WindowHandle, WindowOptions, canvas, div, linear_color_stop,
    linear_gradient, point, prelude::*, px, quad, size, transparent_black,
};
use serde_json::json;

use crate::app::{Browser, BrowserEvent, with_browser};
use crate::menu::CardKind;
use crate::ui::agent_sheet;
use crate::ui::ask_bar;
use crate::ui::blocked_popups;
use crate::ui::bookmarks_bar::{self, BookmarksBar};
use crate::ui::capture;
use crate::ui::field::{Field, FieldEvent, FieldMode, FieldStyle};
use crate::ui::find_bar::{FindBar, FindEvent};
use crate::ui::foot;
use crate::ui::guarded;
use crate::ui::layout;
use crate::ui::notice;
use crate::ui::offer_list::OfferList;
use crate::ui::page_slot::{
    DividerHold, Radii, SharedHost, SplitLook, SplitSlot, page_slot, prune_pages,
};
use crate::ui::pages::bookmarks::BookmarksPage;
use crate::ui::pages::history::HistoryPage;
use crate::ui::pages::settings::SettingsPage;
use crate::ui::pages::slot_page;
use crate::ui::pages::welcome::WelcomePage;
use crate::ui::peek::{Outcome, PEEK_EDGE, PeekAction, Reporter};
use crate::ui::peek_panel::{PeekOverlay, SidebarPanel};
use crate::ui::sidebar::{self, ScrollKey};
use crate::ui::space_forms;
use crate::ui::space_motion::{Fed, Lookup, Motion, Phase, SpaceMotion, Took, Way};
use crate::ui::suggestions::{self, Line, Suggestions};
use crate::ui::tab_row::{IconImages, TOP_HEIGHT, tab_row};
use crate::ui::theme::{self, FrameColours, Theme};
use crate::ui::toolbar;
use crate::ui::update_bar;
use crate::ui::win_menu::{self, MenuAction, WinMenuPanel};
use crate::ui::windows;
use crate::wiring::log;

pub(super) type SharedOverlay = Rc<RefCell<Option<Overlay<Suggestions>>>>;

/// The gap between the field and the suggestions panel.
const PANEL_GAP: f32 = 4.;

/// The suggestions panel is at least this wide: the pill in the toolbar can be narrower than a line
/// of suggestions needs (it shrinks to 140 pt in a narrow window), so the panel is left-aligned to
/// the pill and reaches out over the page.
const PANEL_MIN_W: f32 = 420.;

/// The toolbar's height with the tabs across the top.
const TOP_BAR_H: f32 = 40.;

/// `DRAWABLES` on a GPUI window.
pub(crate) fn limit_drawables(window: &Window) {
    match crate::platform::sys::window::limit_drawables(window, DRAWABLES) {
        Ok(true) => {}
        Ok(false) => log("drawable count: the window's layer is not a CAMetalLayer"),
        Err(e) => log(&format!("drawable count: {e}")),
    }
}

/// `n` points as GPUI's `f32` (sizes here are at most 4000, exact in an `f32`).
fn f32_of(n: u32) -> f32 {
    u16::try_from(n).map_or(f32::from(u16::MAX), f32::from)
}

/// The frame's gradient, top to bottom (one quad: no blur, no vibrancy).
pub(super) fn frame_gradient(colours: &FrameColours) -> Background {
    linear_gradient(
        180.,
        linear_color_stop(colours.sidebar_top, 0.),
        linear_color_stop(colours.sidebar_bottom, colours.fade),
    )
}

/// Is the new-tab page what the selected tab shows (a blank tab)? Its own search box is the address
/// field there, and takes the keyboard.
fn new_tab_page_shown(state: &BrowserState) -> bool {
    state
        .strip
        .selected_tab()
        .is_some_and(crate::ui::pages::newtab::shows)
}

/// Whether the address field is on screen this frame: always with the tabs on top (the bar has
/// it), and with the tabs on the left where the toolbar has room for the pill and the page is not
/// the new-tab page (which has a search box of its own: the toolbar shows buttons only, as in the
/// references).
fn field_visible(plan: &layout::Plan, left: bool, new_tab_page: bool) -> bool {
    !left
        || (!new_tab_page
            && plan.toolbar.is_some_and(|t| {
                toolbar::geometry_with_right(
                    t.w,
                    plan.toolbar_inset() + plan.toolbar_leading_w,
                    plan.toolbar_right_reserve,
                )
                .pill
                .is_some()
            }))
}

/// What the window does with the address field this frame (`pill_state`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PillState {
    /// The pill is drawn in the toolbar (the toolbar is handed the field).
    shown: bool,
    /// The field is being edited but is on no screen: the edit ends and the page gets the keyboard
    /// (after this frame). This is how ⌘L and ⌘T on a blank tab reach the new-tab page's search box:
    /// the engine asks for the field (`FocusField`), the field begins editing, and since the page has
    /// a box of its own the pill is not drawn, so the edit is handed on (P6 review layout M2).
    hand_off: bool,
}

/// The pill's state from what decides it: the selected tab (a blank one shows the new-tab page, whose
/// own box is the address field), the plan (a toolbar too narrow for the pill hides it), the tab
/// position, whether the field is in a mode (Search Tabs, Rename: P3e, the pill is shown on the
/// new-tab page too, since that page's box cannot do either; only there, so a toolbar too narrow
/// for the pill still hands a mode's edit off, P3e review F7), and whether the field is being
/// edited. Pure, so the hand-off is a unit test; `render` is the one place that uses it
/// (`render_hands_the_keyboard_on_and_draws_the_pill_by_pill_state`).
fn pill_state(
    state: &BrowserState,
    plan: &layout::Plan,
    left: bool,
    in_mode: bool,
    editing: bool,
) -> PillState {
    let shown = field_visible(plan, left, new_tab_page_shown(state) && !in_mode);
    PillState {
        shown,
        hand_off: field_off_screen(editing, left, shown),
    }
}

/// What the address field's edit belongs to: the selected tab and the current space. An edit that
/// began on one and finds the browser on another is stale.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Selection {
    tab: Option<TabId>,
    space: SpaceId,
}

/// The selection of `state`.
fn selection_of(state: &BrowserState) -> Selection {
    Selection {
        tab: state.strip.selected,
        space: state.spaces.current(),
    }
}

/// Is an edit of the address field stale: it is being edited, and the selected tab or the current
/// space is not the one it began on? Then what is in the pill (a private address typed after ⌘L, say)
/// belongs to another page and must not be shown on, or submitted to, this one (P6 review layout M1).
fn edit_is_stale(editing: bool, began_on: Selection, now: Selection) -> bool {
    editing && began_on != now
}

/// Has the keyboard lost its holder: the selected tab or the current space moved on and no edit of the
/// address field is going (that one is `edit_is_stale`'s)? The old page's box (the new-tab page's
/// search box, an internal page's search field) is no longer drawn but still has GPUI's focus, and
/// GPUI then answers menu items as if nothing in the window had focus: "Rename Tab…" and "Pin or
/// Unpin Tab", which the window root listens for (`WindowView::render`), went grey until a click in
/// the page (B3 pass, F2).
fn focus_is_orphaned(editing: bool, before: Selection, now: Selection) -> bool {
    !editing && before != now
}

/// Whether the window's first keyboard focus goes to the address field instead of the page: with the
/// tabs across the top and a blank tab, where the strip's field is on screen and the new-tab page's
/// box does not take the keyboard by itself (`newtab::wants_keyboard`). With the tabs on the left the
/// page has it (the new-tab page's box, for a blank tab) and the pill is never asked.
fn opens_in_field(left: bool, blank_page: bool) -> bool {
    !left && blank_page
}

/// Who gives the address field the keyboard (`WindowView::focus_field`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Asked {
    /// The engine asked for the address (`FocusField`: ⌘L, ⌘T, the first focus).
    Address,
    /// A click in the field, or a mode's own begin (`FieldEvent::Clicked`): an edit begun stays.
    Keep,
}

/// Whether `focus_field` begins an address edit, from the field's state: when nothing is being
/// edited, and when the address is asked for while another mode (Search Tabs, Rename) is on.
fn begins_address(editing: bool, mode: FieldMode, asked: Asked) -> bool {
    !editing || (asked == Asked::Address && mode != FieldMode::Address)
}

/// Where the peek's panel starts, from the window's top: under the toolbar (`top`, the last frame's
/// bottom of it), never so far down that no panel is left.
fn peek_panel_top(top: f32, window_height: f32) -> f32 {
    if top.is_finite() && window_height.is_finite() {
        top.clamp(0., (window_height - 1.).max(0.))
    } else {
        0.
    }
}

/// The toolbar's bottom edge in `plan`, from the window's top: where the peek's panel hangs from (0
/// where there is no toolbar).
fn toolbar_bottom(plan: &layout::Plan) -> f32 {
    plan.toolbar.map_or(0., |t| t.y + t.h)
}

/// The toolbar the asking pill grows from (`ask_bar::place`): the card's with the tabs on the left,
/// the one under the strip with the tabs across the top. A card too low for a toolbar has one of no
/// height at its top.
fn ask_bar_place(
    plan: &layout::Plan,
    left: bool,
    window_w: f32,
    state: &BrowserState,
) -> ask_bar::Bar {
    if !left {
        return ask_bar::Bar {
            x: 0.,
            y: TOP_HEIGHT + 1.,
            w: window_w,
            h: TOP_BAR_H,
            // Its padding, and back, forward and reload with their gaps.
            left: 8. + 3. * 26. + 2. * 4.,
            right: 0.,
        };
    }
    let card = plan.card;
    let bar = plan.toolbar.unwrap_or(layout::Rect { h: 1., ..card });
    let reserve = plan.toolbar_right_reserve;
    let place = toolbar::geometry_with_right(
        bar.w,
        plan.toolbar_inset() + plan.toolbar_leading_w,
        reserve,
    );
    let split_on =
        crate::ui::split_view::shown(&state.strip, state.settings.flags.split_view).is_some();
    ask_bar::Bar {
        x: bar.x,
        y: bar.y,
        w: bar.w,
        h: bar.h,
        left: place.buttons_end,
        right: reserve
            + toolbar::split_buttons_room(split_on, bar.w, place.buttons_end, place.pill, reserve),
    }
}

/// The peek panel's rectangle `(x, y, width, height)` in the window: `width` wide, from under the
/// toolbar (`peek_panel_top`) to the window's bottom, at least one point high. Not from 0: the
/// toolbar's toggle and the traffic lights above it must stay in view and clickable (P6 review
/// layout M3).
fn peek_rect(top: f32, width: f32, window_height: f32) -> (f32, f32, f32, f32) {
    let top = peek_panel_top(top, window_height);
    (0., top, width, (window_height - top).max(1.))
}

/// Milliseconds since `clock`, for the peek's machine.
fn now_ms(clock: Instant) -> u64 {
    u64::try_from(clock.elapsed().as_millis()).unwrap_or(u64::MAX)
}

/// Whether a folded sidebar peeks over the page when the pointer rests at the window's left edge:
/// a child window ([`SidebarPanel`] in an `Overlay`), made on the first peek and hidden after. This
/// is the one switch of the plan's fallback for Task 4 (P3c): `false` makes no overlay window at
/// all, no pointer monitor and no timer; the folded sidebar then comes back by a click on a strip
/// of `PEEK_EDGE` points at the window's left edge (`edge_strip`) or by ⌘S. The controller decides
/// it from the footprint with the overlay created and hidden. See the devlog.
pub const PEEK_OVERLAY_ON: bool = true;

/// How often the pointer is asked for while a dwell or a grace runs, in milliseconds.
const PEEK_POLL_MS: u64 = 50;

/// The strip lies in the frame's gap beside the card, which is `CARD_GAP` wide: a page is a native
/// view and covers anything GPUI draws over it, so the strip must fit in the gap.
const _: () = assert!(PEEK_EDGE <= layout::CARD_GAP);

/// Whether the left edge is a strip to click: the fallback of the peek (no overlay, or one that
/// could not be opened), in Left mode, with the sidebar away from the layout. Not in full screen:
/// the card has no gap there (the page reaches the edge and its native view would cover the strip),
/// so a folded sidebar comes back with ⌘S only. A documented limit of the fallback.
fn edge_strip(
    overlay_on: bool,
    overlay_failed: bool,
    left: bool,
    sidebar_in_layout: bool,
    full_screen: bool,
) -> bool {
    left && !sidebar_in_layout && !full_screen && (!overlay_on || overlay_failed)
}

/// Whether the peek is wanted: the overlay is on and works, the tabs are on the left and the
/// sidebar is not in the layout (folded by the person or for the frame).
fn peek_wanted(
    overlay_on: bool,
    overlay_failed: bool,
    left: bool,
    sidebar_in_layout: bool,
) -> bool {
    overlay_on && !overlay_failed && left && !sidebar_in_layout
}

/// What holds the peek out besides the pointer being over it: a popover of the foot is open in the
/// peek's panel. It keeps the sidebar out; it goes (after its grace) when the popover has gone and
/// the pointer is away. (The address field held it too while it lived in the sidebar; it is the
/// toolbar's now, in the main window, and holds nothing. One flag per holder, so that one letting go
/// cannot let go for another: P5 review S4 M3.)
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct PeekHold {
    foot: bool,
}

impl PeekHold {
    /// Is the peek held out?
    fn held(self) -> bool {
        self.foot
    }

    /// A popover of the foot opened in the panel.
    fn foot_opened(&mut self, peek: &mut Reporter) {
        self.foot = true;
        peek.hold(self.held());
    }

    /// The popover is gone, by whatever way (its Esc, its card's answer, the foot dropped, the panel's
    /// window closed, the panel losing the key window): the hold is let go of **in the machine
    /// too**, or its own flag would stay set and the next peek would not close when the pointer
    /// leaves (P5 review L2). True when the machine owes a timer.
    fn foot_gone(&mut self, peek: &mut Reporter) -> bool {
        self.foot = false;
        peek.hold(self.held())
    }
}

/// How a popover of the foot gets AppKit's first responder (GPUI focus is the foot's own).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FootKeyboard {
    /// The main window: its GPUI view becomes the first responder (`HostView::focus_gpui`), as for
    /// the address field, the find bar and a dialog's field.
    GpuiView,
    /// The peek's panel: it becomes the key window with its GPUI view the first responder
    /// (`Overlay::make_key`), as for the address field while the sidebar peeks.
    PanelKey,
    /// The panel is not there (it was closed meanwhile): nothing to move.
    Nothing,
}

/// Where the keyboard of a popover of the foot goes: `panel` says which window the foot is in,
/// `peek_visible` and `panel_open` what the peek is now.
fn foot_keyboard(panel: bool, peek_visible: bool, panel_open: bool) -> FootKeyboard {
    match (panel, peek_visible && panel_open) {
        (false, _) => FootKeyboard::GpuiView,
        (true, true) => FootKeyboard::PanelKey,
        (true, false) => FootKeyboard::Nothing,
    }
}

/// Where a menu item's card (`app::open_space_card`) opens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CardRoute {
    /// In the foot, where the sidebar is drawn.
    Foot,
    /// Nowhere it could be drawn: the person is told where the cards are, and how to bring them
    /// back (`CardNeeds`).
    Say(CardNeeds),
}

/// Why a card has nowhere to open, and so what the notice says (P5 review L5: each is the true
/// thing for its case; ⌘S only helps when the sidebar is folded or peeking).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CardNeeds {
    /// The tabs are across the top: there is no sidebar to show, the menu moves them.
    TabsOnTop,
    /// The sidebar is folded away.
    Folded,
    /// The sidebar is out only as a peek, over the page, and goes with the pointer.
    Peeking,
    /// The window is too narrow for the sidebar (a toolbar has the field instead).
    Squeezed,
}

/// A card opens in the foot when the window has one and its sidebar is drawn; otherwise the way
/// to the foot depends on what hides it: the tabs across the top (no foot at all), a narrow window,
/// a peek, or the fold.
fn card_route(has_foot: bool, sidebar_drawn: bool, squeezed: bool, peeking: bool) -> CardRoute {
    if !has_foot {
        CardRoute::Say(CardNeeds::TabsOnTop)
    } else if sidebar_drawn {
        CardRoute::Foot
    } else if squeezed {
        CardRoute::Say(CardNeeds::Squeezed)
    } else if peeking {
        CardRoute::Say(CardNeeds::Peeking)
    } else {
        CardRoute::Say(CardNeeds::Folded)
    }
}

impl CardNeeds {
    /// What the notice says on macOS (`pc == false`) or Windows (`pc == true`, parity `D-20`).
    const fn text_for(self, pc: bool) -> &'static str {
        let copy = crate::ui::os_copy::for_pc(pc);
        match self {
            CardNeeds::TabsOnTop => copy.card_tabs_on_top,
            CardNeeds::Folded => copy.card_folded,
            CardNeeds::Peeking => copy.card_peeking,
            CardNeeds::Squeezed => {
                "The window is too narrow for the sidebar. Make it wider to use spaces and profiles."
            }
        }
    }

    /// What the notice says on the current OS.
    const fn text(self) -> &'static str {
        self.text_for(crate::ui::os_copy::IS_WINDOWS)
    }
}

/// The address field is being edited but is on no screen: the tabs are on the left and the toolbar
/// is too narrow for the pill (it hides under `toolbar::PILL_MIN_W`; the window's minimum width
/// keeps that from happening, the rule is the defensive path). Its edit and its suggestions window
/// must end, or the keyboard goes to a field nobody sees and the suggestions window hangs over the
/// page. (With the tabs on top the toolbar always has the field.)
fn field_off_screen(editing: bool, left: bool, pill_shown: bool) -> bool {
    editing && left && !pill_shown
}

/// The height of the strip across the top of the Left window's right column that moves the window
/// (`drag_area`): the card's top gap. The toolbar's empty parts and the sidebar's top row move the
/// window too; the strip is what is left of the grip above the card (Search keeps an 8 pt strip for
/// the same reason, Fold.swift DragStrip). The window has `app_owns_titlebar_drag`, so without a
/// drag area AppKit would neither move nor zoom it. None in full screen (the card has no gap there,
/// and macOS owns the window's position) and in Top mode (the tab strip has its own drag areas).
fn top_drag_height(plan: &layout::Plan, window: (f32, f32), left: bool) -> f32 {
    if left { plan.gaps(window).top } else { 0. }
}

/// The width of the handle on the sidebar's right edge, in points.
const HANDLE_W: f32 = 5.;

/// The sidebar's width while its edge is dragged: where it was when the press began plus how far
/// the pointer has moved since, kept within the limits. A pointer or a start that is not a number
/// leaves the default (R5: nothing here may hand the layout a NaN).
fn drag_width(start_w: f32, start_x: f32, x: f32) -> f32 {
    let w = start_w + (x - start_x);
    if w.is_finite() {
        w.clamp(layout::SIDEBAR_MIN, layout::SIDEBAR_MAX)
    } else {
        layout::SIDEBAR_W
    }
}

/// The whole number of points `window.setSidebarWidth` takes for a live width: the nearest one
/// within the limits (the command clamps again; this is where a float becomes a number of points).
fn whole_width(w: f32) -> u32 {
    if !w.is_finite() {
        return SIDEBAR_WIDTH_DEFAULT;
    }
    let w = w.round();
    (SIDEBAR_WIDTH_MIN..=SIDEBAR_WIDTH_MAX)
        .find(|n| f32_of(*n) >= w)
        .unwrap_or(SIDEBAR_WIDTH_MAX)
}

/// A drag of the sidebar's edge: where the pointer and the edge were when the press began.
#[derive(Debug, Clone, Copy, PartialEq)]
struct EdgeDrag {
    start_x: f32,
    start_w: f32,
}

/// The sidebar's width handle as a state machine: what the pointer did to it and which
/// `window.setSidebarWidth` that asks for. Pure, so "one command per drag, none per move" is a
/// test and not a promise.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct EdgeResize {
    drag: Option<EdgeDrag>,
    /// The width the drag shows meanwhile: view state, never saved until the button goes up.
    live: Option<f32>,
}

impl EdgeResize {
    fn is_dragging(&self) -> bool {
        self.drag.is_some()
    }

    /// A press at `x`: a drag begins (the edge is `drawn` points out now); a double click puts the
    /// width back to the default instead, which is the one command it asks for.
    fn press(&mut self, click_count: usize, x: f32, drawn: f32) -> Option<u32> {
        if click_count >= 2 {
            *self = EdgeResize::default();
            return Some(SIDEBAR_WIDTH_DEFAULT);
        }
        self.drag = Some(EdgeDrag {
            start_x: x,
            start_w: drawn,
        });
        None
    }

    /// The pointer is at `x`: the live width follows it (`.0` says it changed, so the window
    /// redraws). A move with the button no longer down (it went up where no one heard) ends the
    /// drag as a release does (`.1`). No command on any other move.
    fn moved(&mut self, x: f32, left_down: bool) -> (bool, Option<u32>) {
        let Some(drag) = self.drag else {
            return (false, None);
        };
        if !left_down {
            return (true, self.release());
        }
        let width = drag_width(drag.start_w, drag.start_x, x);
        let changed = self.live != Some(width);
        self.live = Some(width);
        (changed, None)
    }

    /// The button goes up: the one command of the drag, with the width shown, if the pointer moved
    /// at all; the live width is view state no more.
    fn release(&mut self) -> Option<u32> {
        let was = self.drag.take();
        let live = self.live.take();
        was.and(live).map(whole_width)
    }
}

/// How many drawables each GPUI window's `CAMetalLayer` may hold (GPUI asks for 3), the main
/// window's and the suggestions overlay's (`emblem_sys_mac::window::limit_drawables`). Each is a
/// window-sized `IOSurface` in our own footprint: 15 MB at 1200×800 pt on a 2× display.
///
/// Measured in Task 19, own footprint in MB, 1200×800 pt at 2×:
/// - `cargo xtask bench demo-local`, 10 runs each: with 3, median 76.3 and p90 91.1 (4 runs of 10
///   held a third 15 MB surface); with 2, median 76.0 and p90 76.3.
/// - `cargo xtask bench footprint --runs 10`: no third surface with either (median 77.5 both; p90
///   77.6 with 3, 77.9 with 2).
///
/// A resize and a self-scrolling page draw correctly with 2 (`footprint --smoke`).
pub const DRAWABLES: usize = 2;

/// Whether a web page is clipped to the card's rounded bottom corners (`HostView::
/// set_corner_radius`; the top ones are square, the toolbar is above the page).
/// This is the one switch of the plan's fallback (P3c Task 1 step 9): if the controller's
/// measurements show that the layer mask costs idle CPU or footprint beyond the budget, set it to
/// `false` and rebuild. The web page is then square inside the frame (the gap and the card's edge
/// stay), and what GPUI draws (the slot's ground, an internal page) keeps its rounded corners.
/// Nothing else changes. Not measured by this change.
pub const NATIVE_PAGE_RADIUS_ON: bool = true;

/// The window's content minimum (`layout::WINDOW_MIN_W` by `WINDOW_MIN_H`): the narrowest sidebar,
/// the gap and the narrowest card fit in it, so a sidebar the person did not fold is never
/// squeezed out by a resize, and the toolbar's controls fit (P3c review M2, L5).
fn window_min_size() -> gpui::Size<Pixels> {
    size(px(layout::WINDOW_MIN_W), px(layout::WINDOW_MIN_H))
}

/// The width of the ring around the card, in points.
const CARD_EDGE_W: f32 = 1.;

/// The ring's width for a card of `card_radius`: none where the page is not a card.
fn edge_width(card_radius: f32) -> f32 {
    if card_radius > 0. { CARD_EDGE_W } else { 0. }
}

/// The bottom corner radii of what is inside the card's ring, so the ring and the page are
/// concentric (the page's top corners are square: the toolbar is the card's top). `native_on` is
/// [`NATIVE_PAGE_RADIUS_ON`]; off, the web page stays square.
fn page_radii(card_radius: f32, native_on: bool) -> Radii {
    let inner = (card_radius - edge_width(card_radius)).max(0.);
    Radii {
        gpui: inner,
        native: if native_on { inner } else { 0. },
    }
}

/// Painted last inside the card, over the page: the card's bottom corners and its edge. GPUI clips a
/// child to a rectangle, never to rounded corners, so an internal page's own square ground would
/// show at the two bottom corners (the card's top is the toolbar, which has no ground of its own on
/// the card's rounded one). A quad with a border wider than the corner reaches draws exactly the
/// part outside a rounded rectangle of the card's size (its inner edge has the card's `radius`): in
/// the frame's colour there (`corner`, `theme::corner_colour`), over the corners, kept to a band along the card's bottom
/// so that the top, which the frame's gradient shows through, is left alone. The edge ring goes on
/// top of that. Both are inside the card's box, outside the one-point padding the page sits in, so a
/// web view (a native view that covers GPUI) leaves them visible; they are painted from the theme
/// on every frame, so an appearance change needs nothing else.
fn card_overlay(radius: f32, corner: Hsla, edge: Hsla) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            let reach = px(radius + 2.);
            let around = Bounds::new(
                point(bounds.origin.x - reach, bounds.origin.y - reach),
                size(
                    bounds.size.width + reach + reach,
                    bounds.size.height + reach + reach,
                ),
            );
            let band = Bounds::new(
                point(bounds.origin.x, bounds.bottom() - reach),
                size(bounds.size.width, reach),
            );
            window.with_content_mask(Some(ContentMask { bounds: band }), |window| {
                window.paint_quad(quad(
                    around,
                    px(radius) + reach,
                    transparent_black(),
                    reach,
                    corner,
                    BorderStyle::Solid,
                ));
            });
            window.paint_quad(quad(
                bounds,
                px(radius),
                transparent_black(),
                px(CARD_EDGE_W),
                edge,
                BorderStyle::Solid,
            ));
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

/// Set by a press on a drag area until the pointer moves with the button held (the move starts)
/// or the button goes up. A GPUI global, not a field: the areas are rebuilt on every frame.
struct DragArmed(bool);

impl Global for DragArmed {}

fn arm_drag(cx: &mut App, on: bool) {
    cx.set_global(DragArmed(on));
}

/// The window moves when the pointer moves with the left button held after a press on a drag
/// area: a stale arm (the button went up elsewhere) cannot make a plain hover drag the window.
fn drag_should_start(armed: bool, pressed: Option<MouseButton>) -> bool {
    armed && pressed == Some(MouseButton::Left)
}

/// An empty part of the window's titlebar: dragged, it moves the window; a double click zooms it
/// (as AppKit's own titlebar does). The window asks GPUI to leave the titlebar to the app
/// (`app_owns_titlebar_drag`), so every part that must move the window is one of these: the
/// traffic row of the sidebar, and the empty parts of the strip across the top.
///
/// The move starts on the first pointer move with the button held, not on the press, so a plain
/// click or a double click is still a click (the way Zed's own title bar does it).
pub fn drag_area() -> Div {
    div()
        .window_control_area(WindowControlArea::Drag)
        .on_mouse_down(
            MouseButton::Left,
            |event: &MouseDownEvent, window: &mut Window, cx: &mut App| {
                trampoline::guard(|| {
                    if event.click_count >= 2 {
                        arm_drag(cx, false);
                        window.titlebar_double_click();
                    } else {
                        arm_drag(cx, true);
                    }
                });
            },
        )
        .on_mouse_move(
            |event: &MouseMoveEvent, window: &mut Window, cx: &mut App| {
                trampoline::guard(|| {
                    let armed = cx.try_global::<DragArmed>().is_some_and(|a| a.0);
                    if drag_should_start(armed, event.pressed_button) {
                        arm_drag(cx, false);
                        window.start_window_move();
                    }
                });
            },
        )
        .on_mouse_up(MouseButton::Left, |_, _, cx: &mut App| {
            trampoline::guard(|| arm_drag(cx, false));
        })
        .on_mouse_down_out(|_, _, cx: &mut App| {
            trampoline::guard(|| arm_drag(cx, false));
        })
}

/// `WindowView::planned`: the layout of this frame and what it came from.
struct Planned {
    plan: layout::Plan,
    size: (f32, f32),
    left: bool,
    full_screen: bool,
}

pub struct WindowView {
    browser: Entity<Browser>,
    /// Which of the browser's windows this is (`ui::windows`).
    id: WindowId,
    /// Waits until the window has been still for a moment before its place is kept (`moved`).
    /// It exists only then, so a window at rest has no timer for this.
    still: Option<Task<()>>,
    /// The title the window system has (the Window menu, Mission Control).
    title: SharedString,
    field: Entity<Field>,
    /// The agent ask that last ended an edit of the address field, so that each does it once.
    agent_ask: Option<ask_bar::Ask>,
    /// The find bar (⌘F), between the dialog banner and the page slot while it is open.
    find: Entity<FindBar>,
    /// The offer list (P4), beside the find bar.
    offer_list: Entity<OfferList>,
    /// The history page's view (`emblem://history`): it keeps its search between redraws.
    history: Entity<HistoryPage>,
    /// The bookmarks page's view (`emblem://bookmarks`), as the history's.
    bookmarks: Entity<BookmarksPage>,
    /// The settings page's view (`emblem://settings`): it keeps its search and its open picker.
    settings: Entity<SettingsPage>,
    /// The Welcome page's view (`emblem://welcome`): its screen and choices while it is open.
    welcome: Entity<WelcomePage>,
    /// The bookmarks bar under the toolbar, drawn only while its flag is on.
    bar: Entity<BookmarksBar>,
    slot_focus: FocusHandle,
    /// The split view's divider (#28): a drag going on, and the slot's width it shares out.
    divider: DividerHold,
    newtab_drafts: crate::ui::pages::newtab::DraftHold,
    host: SharedHost,
    overlay: SharedOverlay,
    overlay_place: SharedPlace,
    lines: Vec<Line>,
    chosen: Option<usize>,
    /// The site icons' images, kept between redraws of the tab row. Shared with the sidebar list's
    /// row builder, which runs when the list is laid out.
    icons: Rc<RefCell<IconImages>>,
    /// The sidebar list's scroll state, and what the last frame scrolled it for (`scroll_step`).
    tab_scroll: UniformListScrollHandle,
    pin_scroll: ScrollHandle,
    scroll_key: Option<ScrollKey>,
    /// The sidebar's width as the last frame drew it (the plan may have narrowed it).
    sidebar_drawn: f32,
    /// The edge being dragged, and the width the drag shows meanwhile (view state: one
    /// `window.setSidebarWidth` when the button goes up, not one per move).
    resize: EdgeResize,
    /// The peek of a folded sidebar (P3c Task 4): the machine and what the window owes it, the
    /// overlay (made on the first peek), whether it is on screen, and whether it could not be
    /// opened (then the edge is a strip to click).
    peek: Rc<RefCell<Reporter>>,
    peek_overlay: Option<PeekOverlay>,
    peek_visible: bool,
    peek_failed: bool,
    /// The recent-tab switcher's host (P3e, ⌃Tab with `tab_switching` on): empty at rest.
    switcher: crate::ui::switcher::SwitcherHost,
    /// What holds the peek out besides the pointer: a popover of the foot in the panel.
    hold: PeekHold,
    /// Where the peek's panel starts, from the window's top: under the toolbar, so that the toggle
    /// and the lights stay in view (the last frame's).
    peek_top: f32,
    /// The selected tab and space as the last browser change (or ⌘L) saw them: an edit of the field
    /// that began on another is stale (`edit_is_stale`).
    selection: Selection,
    /// This window's foot of the sidebar as the last frame made it (`None` while there is none):
    /// a menu item that opens one of its cards asks it.
    foot: Option<WeakEntity<foot::Foot>>,
    /// The window's size as the last frame saw it (the overlay is as high).
    window_size: (f32, f32),
    /// The main window's handle (a click in the peek's panel reports to this window).
    main: Option<WindowHandle<WindowView>>,
    /// Windows App Menu overlay (`Option A`: opened from the sidebar header / folded toolbar button).
    win_menu_overlay: Option<Overlay<WinMenuPanel>>,
    win_menu_open: bool,
    win_menu_closed_at: Option<Instant>,
    /// Where the sidebar's top-row button was drawn last frame, for the App Menu that hangs under
    /// it on the Mac (`toggle_win_menu`).
    header_bounds: Rc<Cell<Bounds<Pixels>>>,
    /// The sidebar changing Space (`space_motion`): the animation after a change, and the swipe
    /// that Follow is moving the list with.
    motion: Motion,
    /// A timer is running that lets a swipe go when its events stop (`arm_swipe_timer`).
    swipe_timer: bool,
    clock: Instant,
    _subscriptions: Vec<Subscription>,
}

/// How long the window is still before its place is kept.
const STILL: Duration = Duration::from_millis(500);

/// See `WindowView::set_title`.
fn window_title(state: &BrowserState) -> SharedString {
    let named = state
        .strip
        .selected_tab()
        .filter(|tab| state.settings.flags.several_windows && !tab.private)
        .map(|tab| tab.name.as_deref().unwrap_or(&tab.title).trim())
        .filter(|title| !title.is_empty());
    match named {
        Some(title) => title.chars().take(120).collect::<String>().into(),
        None => "Emblem".into(),
    }
}

/// The list of Spaces as the animation reads it (`space_motion::Lookup`).
struct SpaceList<'a>(&'a emblem_domain::spaces::Spaces);

impl Lookup for SpaceList<'_> {
    fn position(&self, space: SpaceId) -> Option<usize> {
        self.0.index_of(space)
    }

    fn neighbour(&self, way: Way) -> Option<SpaceId> {
        Some(match way {
            Way::Next => self.0.next_id(),
            Way::Prev => self.0.prev_id(),
        })
    }
}

/// What the sidebar plays when the Space changes now: the setting, unless there is nothing to
/// change between (the `spaces` flag is off, or there is one Space) or the system asks for reduced
/// motion, which keeps everything still and the Space changes at once.
fn motion_now(state: &BrowserState) -> SpaceMotion {
    if !state.settings.flags.spaces
        || !state.spaces.several()
        || crate::platform::sys::os::reduce_motion()
    {
        SpaceMotion::None
    } else {
        state.settings.space_motion
    }
}

/// The browser window's options: a transparent titlebar (the page and the sidebar reach the
/// window's top edge and the traffic lights float over them, 14 pt in and 13 pt down), a minimum
/// size the sidebar and the card fit in, and the titlebar left to the app: AppKit neither drags the
/// window from it nor holds back a click in it while it waits for a double click (macOS 27), so
/// `drag_area`s move the window.
fn window_options(bounds: Bounds<Pixels>) -> WindowOptions {
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: Some(TitlebarOptions {
            title: Some("Emblem".into()),
            appears_transparent: true,
            traffic_light_position: (!cfg!(windows)).then(|| point(px(14.), px(13.))),
        }),
        window_min_size: Some(window_min_size()),
        app_owns_titlebar_drag: true,
        ..WindowOptions::default()
    }
}

/// Opens the browser window `id` at `bounds` (and its suggestions overlay, hidden). `front` says
/// whether it takes the keyboard. `ui::windows` is the one that calls it.
pub(super) fn open(
    browser: Entity<Browser>,
    id: WindowId,
    front: bool,
    bounds: Bounds<Pixels>,
    cx: &mut App,
) -> Result<WindowHandle<WindowView>, String> {
    let host: SharedHost = Rc::default();
    let overlay: SharedOverlay = Rc::default();
    let options = WindowOptions {
        focus: front,
        ..window_options(bounds)
    };
    let looked_at = browser.clone();
    let (built_host, built_overlay) = (host.clone(), overlay.clone());
    let handle = cx
        .open_window(options, move |window, cx| {
            limit_drawables(window);
            match HostView::attach(window) {
                Ok(view) => *built_host.borrow_mut() = Some(view),
                Err(e) => log(&format!("no native view for pages: {e}")),
            }
            let before = windows::look(&browser, id, cx);
            let view = cx.new(|cx| {
                WindowView::new(browser.clone(), id, built_host, built_overlay, window, cx)
            });
            windows::look_back(&browser, before, cx);
            view
        })
        .map_err(|e| e.to_string())?;

    let opened = match host.try_borrow() {
        Ok(view) => view.as_ref().map(|view| {
            Overlay::open(cx, view, |window, cx| {
                limit_drawables(window);
                cx.new(|_| Suggestions {
                    main: Some(handle),
                    ..Suggestions::new()
                })
            })
        }),
        Err(_) => None,
    };
    match opened {
        Some(Ok(panel)) => *overlay.borrow_mut() = Some(panel),
        Some(Err(e)) => log(&format!("no suggestions panel: {e}")),
        None => {}
    }
    let before = windows::look(&looked_at, id, cx);
    let opened = handle.update(cx, |root, window, cx| root.opened(window, cx));
    windows::look_back(&looked_at, before, cx);
    opened.map_err(|e| e.to_string())?;
    Ok(handle)
}

impl WindowView {
    fn new(
        browser: Entity<Browser>,
        id: WindowId,
        host: SharedHost,
        overlay: SharedOverlay,
        window: &mut Window,
        cx: &mut Context<WindowView>,
    ) -> WindowView {
        let field = cx.new(|cx| Field::new(browser.clone(), cx));
        let find = cx.new(|cx| FindBar::new(browser.clone(), window, cx));
        let offer_list = cx.new(|cx| OfferList::new(browser.clone(), cx));
        let history = cx.new(|cx| HistoryPage::new(browser.clone(), cx));
        let bookmarks = cx.new(|cx| BookmarksPage::new(browser.clone(), cx));
        let slot_focus = cx.focus_handle();
        let settings =
            cx.new(|cx| SettingsPage::new(browser.clone(), slot_focus.clone(), window, cx));
        let welcome =
            cx.new(|cx| WelcomePage::new(browser.clone(), host.clone(), slot_focus.clone(), cx));
        let bar = cx.new(|cx| BookmarksBar::new(browser.clone(), cx));
        let subscriptions = vec![
            // Every engine notify (a command, a web event, a timer, the pressure, the tick):
            // pages the engine dropped leave the window now, not at the next paint, which a
            // hidden window never gets (I1), and an edit of the address field that began on
            // another tab or space ends (`browser_changed`).
            cx.observe_in(&browser, window, |this, browser, window, cx| {
                trampoline::guard(|| this.browser_changed(&browser, window, cx));
            }),
            // The person went to this window: the state follows.
            cx.observe_window_activation(window, |this, window, cx| {
                if window.is_window_active() {
                    trampoline::guard(|| {
                        windows::came_to_front(&this.browser.clone(), this.id, cx)
                    });
                }
            }),
            cx.observe_window_bounds(window, |this, window, cx| {
                trampoline::guard(|| this.moved(window, cx));
            }),
            cx.subscribe_in(&browser, window, |this, _, e: &BrowserEvent, window, cx| {
                // What the browser says is for the window in front.
                if this.browser.read(cx).state().windows.front() != this.id {
                    return;
                }
                trampoline::guard(|| match e {
                    BrowserEvent::FocusField => this.focus_field(Asked::Address, window, cx),
                    BrowserEvent::FocusFind => this.focus_find(window, cx),
                    // A pick began: Esc must reach the page's picker.
                    BrowserEvent::FocusPage => {
                        this.leave_field(cx);
                        this.focus_page(window, cx);
                    }
                    BrowserEvent::ResizeWindow { width, height } => {
                        let to = size(px(f32_of(*width)), px(f32_of(*height)));
                        window.resize(to);
                    }
                    BrowserEvent::FootOpened { panel } => this.foot_opened(*panel),
                    BrowserEvent::FootClosed { panel } => this.foot_closed(*panel, cx),
                });
            }),
            cx.subscribe_in(&find, window, |this, _, e: &FindEvent, window, cx| {
                trampoline::guard(|| match e {
                    FindEvent::FocusPage => this.focus_page(window, cx),
                });
            }),
            cx.subscribe_in(&field, window, |this, _, e: &FieldEvent, window, cx| {
                trampoline::guard(|| this.on_field(e, window, cx));
            }),
            cx.observe_window_appearance(window, |_, _, cx| cx.notify()),
            cx.on_release(|this: &mut WindowView, cx| {
                let panel = this.overlay.borrow_mut().take();
                if let Some(panel) = panel {
                    panel.close(cx);
                }
                if let Some(panel) = this.peek_overlay.take() {
                    panel.close(cx);
                }
                if let Some(panel) = this.win_menu_overlay.take() {
                    panel.close(cx);
                }
                // A switch in progress ends: its key monitor must not outlive the window.
                this.switcher.release(cx);
            }),
        ];
        let selection = selection_of(browser.read(cx).state());
        WindowView {
            browser,
            id,
            still: None,
            title: "Emblem".into(),
            field,
            agent_ask: None,
            find,
            offer_list,
            history,
            bookmarks,
            settings,
            welcome,
            bar,
            slot_focus,
            divider: DividerHold::default(),
            newtab_drafts: crate::ui::pages::newtab::DraftHold::default(),
            host,
            overlay,
            overlay_place: SharedPlace::default(),
            lines: Vec::new(),
            chosen: None,
            icons: Rc::default(),
            tab_scroll: UniformListScrollHandle::new(),
            pin_scroll: ScrollHandle::new(),
            scroll_key: None,
            sidebar_drawn: layout::SIDEBAR_W,
            resize: EdgeResize::default(),
            peek: Rc::new(RefCell::new(Reporter::new(layout::SIDEBAR_W))),
            peek_overlay: None,
            peek_visible: false,
            peek_failed: false,
            switcher: crate::ui::switcher::SwitcherHost::default(),
            hold: PeekHold::default(),
            peek_top: 0.,
            selection,
            foot: None,
            window_size: (1., 1.),
            main: None,
            win_menu_overlay: None,
            win_menu_open: false,
            win_menu_closed_at: None,
            header_bounds: Rc::default(),
            motion: Motion::default(),
            swipe_timer: false,
            clock: Instant::now(),
            _subscriptions: subscriptions,
        }
    }

    /// The sidebar is about to ask for a change of Space by `way` (a swipe, a side button): the
    /// animation takes the side from it, not from the order of the list, which wraps round.
    pub(crate) fn hint_space_way(&mut self, way: Way) {
        self.motion.hint(way);
    }

    /// A scroll on the sidebar, while Follow is the motion: the list moves with the fingers. Says
    /// whether the swipe took the event (`Took`); with any other motion it takes nothing.
    pub(crate) fn space_scroll(
        &mut self,
        delta: (f32, f32),
        phase: Phase,
        precise: bool,
        width: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Took {
        let state = self.browser.read(cx).state();
        // A swipe over a window behind changes no Space: the one in front is not the one under the
        // pointer.
        if state.windows.front() != self.id || motion_now(state) != SpaceMotion::Follow {
            return Took::Passed;
        }
        let now = Instant::now();
        match self.motion.drag.feed(now, delta, phase, precise, width) {
            Fed::Ignored => Took::Idle,
            Fed::Moved => {
                self.arm_swipe_timer(window, cx);
                cx.notify();
                Took::Taken
            }
            Fed::Released { to, x } => {
                self.release_swipe(now, to, x, cx);
                Took::Taken
            }
        }
    }

    /// The fingers let go with the list `x` points from the middle: on to the next Space (the
    /// command runs, and the animation carries on from where the list is), or back where it was.
    fn release_swipe(&mut self, now: Instant, to: Option<Way>, x: f32, cx: &mut Context<Self>) {
        let width = self.sidebar_drawn.max(1.);
        let (from, neighbour) = {
            let spaces = &self.browser.read(cx).state().spaces;
            let neighbour = if x > 0. {
                spaces.prev_id()
            } else {
                spaces.next_id()
            };
            (spaces.current(), neighbour)
        };
        match to {
            Some(way) => {
                let command = match way {
                    Way::Next => "space.next",
                    Way::Prev => "space.prev",
                };
                with_browser(&self.browser, cx, |b, cx| b.ui(command, json!({}), cx));
                let now_in = self.browser.read(cx).state().spaces.current();
                if now_in != from {
                    self.motion.commit(now, x, width, from, now_in, way);
                } else {
                    self.motion.cancel(now, x, width, neighbour);
                }
            }
            None => self.motion.cancel(now, x, width, neighbour),
        }
        cx.notify();
    }

    /// A swipe whose events have stopped (a wheel, or fingers that lifted without saying so) is let
    /// go by a timer that looks every 60 ms while the swipe is on.
    fn arm_swipe_timer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.swipe_timer {
            return;
        }
        self.swipe_timer = true;
        let executor = cx.background_executor().clone();
        cx.spawn_in(window, async move |this, cx| {
            loop {
                executor.timer(Duration::from_millis(60)).await;
                let again = this
                    .update(cx, |view, cx| view.swipe_tick(cx))
                    .unwrap_or(false);
                if !again {
                    break;
                }
            }
        })
        .detach();
    }

    /// One look of the swipe timer: lets the swipe go if it has gone quiet. Whether the timer
    /// should run again.
    fn swipe_tick(&mut self, cx: &mut Context<Self>) -> bool {
        let now = Instant::now();
        if let Some(Fed::Released { to, x }) = self.motion.drag.poll(now) {
            self.release_swipe(now, to, x, cx);
        }
        let going = self.motion.drag.is_moving();
        if !going {
            self.swipe_timer = false;
        }
        going
    }

    /// Where the parts go now (`layout::plan`), with the window's size and whether it is in full
    /// screen. The fold is the person's (`BrowserState::sidebar_folded`, which this only reads: a
    /// window too narrow for the sidebar folds it for the frame and leaves the state alone), the
    /// width the setting's.
    fn planned(&self, window: &Window, cx: &App) -> Planned {
        let state = self.browser.read(cx).state();
        let left = state.settings.tabs_position == TabsPosition::Left;
        let full_screen = crate::platform::sys::is_full_screen(window);
        let viewport = window.viewport_size();
        let size = (f32::from(viewport.width), f32::from(viewport.height));
        let plan = layout::plan_for(
            layout::Input {
                window: size,
                left,
                folded: state.sidebar_folded,
                full_screen,
                sidebar_w: self
                    .resize
                    .live
                    .unwrap_or_else(|| f32_of(state.settings.sidebar_width)),
                // The pair on screen's split, or the one its divider's drag shows (#28).
                split: crate::ui::split_view::shown(&state.strip, state.settings.flags.split_view)
                    .map(|shown| {
                        (
                            self.divider.live().unwrap_or(shown.pair.permille),
                            shown.pair.axis,
                        )
                    }),
            },
            layout::Chrome::current(),
        );
        Planned {
            plan,
            size,
            left,
            full_screen,
        }
    }

    /// After the window is up: the page-click report, closing quits, and the first focus.
    fn opened(&mut self, window: &mut Window, cx: &mut Context<WindowView>) {
        let weak = cx.entity().downgrade();
        let async_cx = window.to_async(cx);
        self.main = window.window_handle().downcast::<WindowView>();
        if PEEK_OVERLAY_ON
            && let Ok(mut host) = self.host.try_borrow_mut()
            && let Some(host) = host.as_mut()
        {
            // Every mouse move over the window, the page included (a GPUI listener never hears
            // one over a page): noted here, in the machine, and only a Show, a Hide or a timer to
            // start is deferred to the GPUI side. A move when the peek is not wanted costs a
            // borrow and a return.
            let (peek, clock, weak, app) = (
                self.peek.clone(),
                self.clock,
                weak.clone(),
                async_cx.clone(),
            );
            host.on_pointer_move(move |p: Pointer| {
                let Ok(mut reporter) = peek.try_borrow_mut() else {
                    return;
                };
                let out = reporter.report(p.x, p.y, p.inside, now_ms(clock));
                drop(reporter);
                if out.action == PeekAction::None && !out.start_timer {
                    return;
                }
                let weak = weak.clone();
                app.spawn(async move |cx: &mut AsyncWindowContext| {
                    trampoline::guard(|| {
                        let _gone = weak.update(cx, |view, cx| view.peek_after(out, cx));
                    });
                })
                .detach();
            });
        }
        if let Ok(mut host) = self.host.try_borrow_mut()
            && let Some(host) = host.as_mut()
        {
            let (person, keys) = (self.browser.downgrade(), window.to_async(cx));
            host.on_key_down(move |key| {
                // A key an agent pressed in its own page, which the page made no use of: WebKit hands
                // it to the app, where it would go to what the person has open.
                if crate::platform::is_agent_key(key.time) {
                    return false;
                }
                let surface = match key.at {
                    KeyAt::Page(surface) => Some(surface),
                    KeyAt::Chrome => None,
                    KeyAt::Elsewhere => return true,
                };
                let person = person.clone();
                // Deferred: the key can arrive inside a GPUI update.
                keys.spawn(async move |cx: &mut AsyncWindowContext| {
                    trampoline::guard(|| {
                        let _gone = person.update(cx, |b, cx| b.person_used(surface, cx));
                    });
                })
                .detach();
                true
            });
            host.on_page_click(move |surface| {
                let weak = weak.clone();
                // Deferred: the click can arrive inside a GPUI update.
                async_cx
                    .spawn(async move |cx: &mut AsyncWindowContext| {
                        trampoline::guard(|| {
                            let _gone = weak.update_in(cx, |root, window, cx| {
                                root.page_clicked(surface, window, cx);
                            });
                        });
                    })
                    .detach();
            });
        }
        #[cfg(windows)]
        {
            let host = self.host.clone();
            let host_fs = self.host.clone();
            let weak_fs = cx.entity().downgrade();
            let async_fs = window.to_async(cx);
            let browser_fs = self.browser.downgrade();
            let async_exit = window.to_async(cx);
            let (weak_menu, async_menu) = (cx.entity().downgrade(), window.to_async(cx));
            if let Ok(mut h) = self.host.try_borrow_mut()
                && let Some(h) = h.as_mut()
            {
                h.on_fullscreen_exit(move |surface| {
                    let browser_fs = browser_fs.clone();
                    async_exit
                        .spawn(async move |cx: &mut AsyncWindowContext| {
                            trampoline::guard(|| {
                                let _gone = browser_fs.read_with(cx, |b, _| {
                                    b.wk().exit_fullscreen(surface);
                                });
                            });
                        })
                        .detach();
                });
            }
            self.browser.update(cx, |b, _| {
                b.wk_mut().set_context_menu_handler(Box::new(move |menu| {
                    let weak_menu = weak_menu.clone();
                    // Deferred: the page may ask inside a GPUI update.
                    async_menu
                        .spawn(async move |cx: &mut AsyncWindowContext| {
                            trampoline::guard(|| {
                                let _gone = weak_menu.update(cx, |root, cx| {
                                    let Some(main) = root.main else { return };
                                    let (host, size) = (root.host.clone(), root.window_size);
                                    let browser = root.browser.clone();
                                    root.leave_field(cx);
                                    cx.defer(move |cx| {
                                        crate::ui::page_menu::show(
                                            menu, &host, &browser, main, size, cx,
                                        );
                                    });
                                });
                            });
                        })
                        .detach();
                }));
                b.wk_mut().set_focus_handler(Box::new(move |surface| {
                    if let Ok(h) = host.try_borrow()
                        && let Some(h) = h.as_ref()
                    {
                        h.notify_page_focus(surface);
                    }
                }));
                b.wk_mut()
                    .set_fullscreen_handler(Box::new(move |surface, active| {
                        let changed = host_fs
                            .try_borrow()
                            .ok()
                            .and_then(|h| {
                                h.as_ref()
                                    .map(|h| h.set_element_fullscreen(surface, active))
                            })
                            .unwrap_or(false);
                        if changed {
                            let weak_fs = weak_fs.clone();
                            async_fs
                                .spawn(async move |cx: &mut AsyncWindowContext| {
                                    trampoline::guard(|| {
                                        let _gone = weak_fs.update(cx, |_, cx| cx.notify());
                                    });
                                })
                                .detach();
                        }
                    }));
            });
        }
        let (browser, id) = (self.browser.clone(), self.id);
        window.on_window_should_close(cx, move |_, cx| {
            trampoline::guard(|| windows::close(&browser, id, cx))
        });
        // The page has the keyboard (`first_focus`: with the tabs on the left the pill is never
        // asked, so it never has a caret nobody expects).
        self.first_focus(window, cx);
    }

    // ---- focus --------------------------------------------------------------------------------

    fn selected_surface(&self, cx: &App) -> Option<SurfaceId> {
        self.browser
            .read(cx)
            .state()
            .strip
            .selected_tab()
            .and_then(|t| t.surface)
    }

    /// Gives the address field the keyboard. `Asked::Address` (⌘L, ⌘T, the first focus: the
    /// engine's `FocusField`) always ends up editing the address: Search Tabs or Rename end and an
    /// address edit begins, as Search's ⌘L always opens the address. `Asked::Keep` (a click in the
    /// field, a mode's own begin) keeps an edit already begun, in its mode (`begins_address`).
    fn focus_field(&mut self, asked: Asked, window: &mut Window, cx: &mut Context<WindowView>) {
        self.close_win_menu(false, None, cx);
        // The edit begins on the selection as it is now. (The engine asks for the field in the same
        // settle that may have changed the selection, ⌘T for one, before `browser_changed` hears of
        // it: that change is not a stale edit.)
        self.selection = selection_of(self.browser.read(cx).state());
        let (editing, mode) = {
            let field = self.field.read(cx);
            (field.is_editing(), field.mode())
        };
        if begins_address(editing, mode, asked) {
            if editing {
                // A mode's rows (Search Tabs) are not the address's.
                self.lines.clear();
                self.chosen = None;
                self.sync_overlay(cx);
            }
            self.field.update(cx, |field, cx| {
                let address = field.address(cx);
                field.begin(address, cx);
            });
        }
        let focus = self.field.read(cx).focus_handle().clone();
        window.focus(&focus, cx);
        // The pill is in this window: if the peek's panel was the key window (a click in it), the
        // keyboard comes back here first.
        self.peek_give_keyboard_back();
        // And so if it was the asking pill's (⌘L in one of its fields).
        ask_bar::give_keyboard_back();
        self.with_host(|host| host.focus_gpui());
    }

    /// Every browser change, from the one observer: the engine's pages that went leave the window, and
    /// an edit of the address field that began on another tab or space ends, with its suggestions, and
    /// the page has the keyboard. Whatever changed the selection (⌘W, ⌘1-9, Ctrl-Tab, a menu, a row, a
    /// space) passes here, so this is the one place that ends it, as `FindBar::browser_changed` does
    /// for the find bar (P6 review layout M1).
    fn browser_changed(
        &mut self,
        browser: &Entity<Browser>,
        window: &mut Window,
        cx: &mut Context<WindowView>,
    ) {
        if !browser.read(cx).state().windows.contains(self.id) {
            // Closed: the window itself goes at the end of the turn (`ui::windows`).
            return;
        }
        let before = windows::look(browser, self.id, cx);
        self.follow_browser(browser, window, cx);
        windows::look_back(browser, before, cx);
    }

    /// `browser_changed`, with the state pointed at this window.
    fn follow_browser(
        &mut self,
        browser: &Entity<Browser>,
        window: &mut Window,
        cx: &mut Context<WindowView>,
    ) {
        prune_pages(browser, &self.host, cx);
        self.set_title(window, cx);
        let now = selection_of(browser.read(cx).state());
        if edit_is_stale(self.field.read(cx).is_editing(), self.selection, now) {
            self.leave_field(cx);
            self.focus_page(window, cx);
        } else if focus_is_orphaned(self.field.read(cx).is_editing(), self.selection, now) {
            // The page that held the keyboard (the new-tab box, an internal page's search box) went
            // with the old selection: give the keyboard to the page that is up now.
            self.focus_page(window, cx);
        }
        self.selection = now;
        cx.notify();
    }

    /// The window's name for the window system: its page's, with several windows on; "Emblem" for a
    /// private page (Mission Control and the Window menu show it to anyone) and with one window.
    fn set_title(&mut self, window: &mut Window, cx: &App) {
        let title = window_title(self.browser.read(cx).state());
        if self.title != title {
            window.set_window_title(&title);
            self.title = title;
        }
    }

    /// Where the window's pages are, and what its panels hang on.
    pub(super) fn host(&self) -> SharedHost {
        self.host.clone()
    }

    /// The person moved or resized the window: once it has been still for a moment its place is
    /// kept, for the next launch. Only with several windows on: without it the window opens in the
    /// middle of the screen, as it always did.
    fn moved(&mut self, window: &mut Window, cx: &mut Context<WindowView>) {
        if !self.browser.read(cx).state().settings.flags.several_windows {
            return;
        }
        self.still = Some(cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(STILL).await;
            let _gone = this.update_in(cx, |this, window, cx| {
                trampoline::guard(|| this.keep_place(window, cx));
            });
        }));
    }

    fn keep_place(&mut self, window: &mut Window, cx: &mut Context<WindowView>) {
        let Some(frame) = windows::frame_of(window.window_bounds().get_bounds()) else {
            return;
        };
        let known = self.browser.read(cx).state().window_view(self.id);
        if known.is_none_or(|view| view.frame == Some(frame)) {
            return;
        }
        let params = json!({ "id": self.id.0, "frame": frame });
        with_browser(&self.browser, cx, |b, cx| {
            if let Err(e) = b.run("window.setFrame", params, Call::ui(), cx) {
                log(&format!("window.setFrame: {e}"));
            }
        });
    }

    /// The window's first keyboard focus (`opens_in_field`): the page, which for a blank tab is the
    /// new-tab page, whose search box takes it on the next frame (`focus_page` puts GPUI focus on the
    /// slot, which the page redirects), so the pill is never asked; with the tabs across the top and a
    /// blank tab, the strip's field.
    fn first_focus(&mut self, window: &mut Window, cx: &mut Context<WindowView>) {
        let state = self.browser.read(cx).state();
        let left = state.settings.tabs_position == TabsPosition::Left;
        if opens_in_field(left, new_tab_page_shown(state)) {
            self.focus_field(Asked::Address, window, cx);
        } else {
            self.focus_page(window, cx);
        }
    }

    /// The find bar's field takes the keyboard from the page or the address field (⌘F), with its
    /// text selected. Done again on the next frame: the bar is drawn from this frame on.
    fn focus_find(&mut self, window: &mut Window, cx: &mut Context<WindowView>) {
        self.leave_field(cx);
        self.find.update(cx, |find, cx| find.select_all(cx));
        let focus = self.find.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        ask_bar::give_keyboard_back();
        self.with_host(|host| host.focus_gpui());
        cx.on_next_frame(window, |this, window, cx| {
            trampoline::guard(|| {
                let focus = this.find.read(cx).focus_handle(cx);
                if this.browser.read(cx).find().is_open() {
                    window.focus(&focus, cx);
                }
            });
        });
    }

    /// The asking pill left with the keyboard: the page has it back.
    pub(super) fn ask_left(&mut self, window: &mut Window, cx: &mut Context<WindowView>) {
        self.focus_page(window, cx);
    }

    /// The page gets the keyboard: GPUI focus on the slot, the selected page first responder (on
    /// the next frame when it is not placed yet).
    fn focus_page(&mut self, window: &mut Window, cx: &mut Context<WindowView>) {
        window.focus(&self.slot_focus, cx);
        if !self.focus_selected_page(cx) {
            cx.on_next_frame(window, |this, _, cx| {
                trampoline::guard(|| {
                    let browser = this.browser.clone();
                    let before = windows::look(&browser, this.id, cx);
                    this.focus_selected_page(cx);
                    windows::look_back(&browser, before, cx);
                });
            });
        }
    }

    /// The page's right-click menu closed and had the keyboard: the page has it again.
    #[cfg(windows)]
    pub(crate) fn page_menu_left(&mut self, window: &mut Window, cx: &mut Context<WindowView>) {
        self.focus_page(window, cx);
    }

    /// A press in this window closed the page's menu, and has done what it does. When it gave nothing
    /// the keyboard (an empty place in the sidebar), the page has it again.
    #[cfg(windows)]
    pub(crate) fn page_menu_pressed(&mut self, window: &mut Window, cx: &mut Context<WindowView>) {
        let taken = window
            .focused(cx)
            .is_some_and(|focus| focus != self.slot_focus);
        // Not a new menu, for one: a right click elsewhere in the page opens it.
        let ours = self.with_host_value(HostView::gpui_has_focus) == Some(true);
        if window.is_window_active() && !taken && ours {
            self.focus_page(window, cx);
        }
    }

    /// The selected tab's page takes the keyboard: its web view, or GPUI for an internal page
    /// (which the slot draws; the slot has GPUI focus already). False when the web view is not
    /// placed yet.
    fn focus_selected_page(&self, cx: &App) -> bool {
        if self.selected_is_internal(cx) {
            return self.with_host(|host| host.focus_gpui());
        }
        match self.selected_surface(cx) {
            Some(surface) => self.with_host(|host| host.focus_page(surface)),
            None => false,
        }
    }

    fn selected_is_internal(&self, cx: &App) -> bool {
        self.browser
            .read(cx)
            .state()
            .strip
            .selected_tab()
            .is_some_and(|t| t.life == Life::Internal || crate::ui::pages::newtab::shows(t))
    }

    fn with_host(&self, f: impl FnOnce(&mut HostView) -> bool) -> bool {
        match self.host.try_borrow_mut() {
            Ok(mut host) => host.as_mut().is_some_and(f),
            Err(_) => false,
        }
    }

    /// A tab in the row was clicked (selected, closed, or a new one): an edit in the field ends,
    /// with its suggestions, and the page has the keyboard.
    pub fn tab_clicked(&mut self, window: &mut Window, cx: &mut Context<WindowView>) {
        // A click in the peek's panel comes from the panel's own window; the page is in this
        // one, so the rest happens here, after the click's own update.
        if let Some(main) = self.main
            && window.window_handle() != main.into()
        {
            cx.defer(move |cx| {
                let _gone = main.update(cx, |root, window, cx| root.tab_clicked(window, cx));
            });
            return;
        }
        if self.win_menu_open {
            self.close_win_menu(false, None, cx);
        }
        if self.field.read(cx).is_editing() {
            self.leave_field(cx);
            self.focus_page(window, cx);
        }
    }

    /// A page took the keyboard by a click. In a split, a click in the partner's page focuses it
    /// (`split.focus {side}`, `split_view::click_command`); one in the focused page asks nothing.
    fn page_clicked(
        &mut self,
        surface: SurfaceId,
        window: &mut Window,
        cx: &mut Context<WindowView>,
    ) {
        // GPUI hears of the page's click only here: this window is the front one now.
        windows::came_to_front(&self.browser.clone(), self.id, cx);
        self.close_win_menu(false, None, cx);
        self.leave_field(cx);
        window.focus(&self.slot_focus, cx);
        with_browser(&self.browser, cx, |b, cx| b.person_used(Some(surface), cx));
        let state = self.browser.read(cx).state();
        if let Some((id, params)) = crate::ui::split_view::click_command(
            &state.strip,
            state.settings.flags.split_view,
            surface,
        ) {
            with_browser(&self.browser, cx, |b, cx| b.ui(id, params, cx));
        }
    }

    // ---- Windows App Menu (Option A) -----------------------------------------------------

    /// Opens or closes the App Menu overlay anchored at `(anchor_x, anchor_y)` in window
    /// coordinates (the sidebar's header button, on both OSes; the Mac keeps its menu bar too).
    pub(crate) fn toggle_win_menu(
        &mut self,
        anchor_x: f32,
        anchor_y: f32,
        window: &mut Window,
        cx: &mut Context<WindowView>,
    ) {
        if self.win_menu_open {
            self.close_win_menu(true, Some(window), cx);
            return;
        }
        // Pressing the trigger button while the menu overlay has focus dismisses the overlay via
        // focus-out moments before `on_mouse_down` reaches this button; swallow that toggle press.
        if self
            .win_menu_closed_at
            .is_some_and(|at| at.elapsed() < Duration::from_millis(200))
        {
            return;
        }
        self.leave_field(cx);
        let rows = win_menu::rows_for(self.browser.read(cx).state());
        let bounds = win_menu::overlay_bounds(anchor_x, anchor_y, &rows, self.window_size);
        let main = self.main;
        if self.win_menu_overlay.is_none() {
            let opened = match self.host.try_borrow() {
                Ok(host) => host.as_ref().map(|host| {
                    Overlay::open(cx, host, move |window, cx| {
                        limit_drawables(window);
                        cx.new(|cx| WinMenuPanel::new(main, window, cx))
                    })
                }),
                Err(_) => None,
            };
            match opened {
                Some(Ok(panel)) => self.win_menu_overlay = Some(panel),
                Some(Err(e)) => {
                    log(&format!("no Windows app menu overlay: {e}"));
                    return;
                }
                None => return,
            }
        }
        let Some(overlay) = self.win_menu_overlay.as_ref() else {
            return;
        };
        let handle = overlay.handle();
        let w = f32::from(bounds.size.width);
        let h = f32::from(bounds.size.height);
        let _gone = handle.update(cx, |panel, window, cx| {
            panel.set_menu(rows, w, h, window, cx);
        });
        overlay.show_at(bounds);
        overlay.make_key();
        self.win_menu_open = true;
        cx.notify();
    }

    /// Closes the Windows App Menu overlay if open.
    pub(crate) fn close_win_menu(
        &mut self,
        return_focus_to_page: bool,
        window: Option<&mut Window>,
        cx: &mut Context<WindowView>,
    ) {
        if !self.win_menu_open {
            return;
        }
        self.win_menu_open = false;
        self.win_menu_closed_at = Some(Instant::now());
        if let Some(overlay) = self.win_menu_overlay.as_ref() {
            overlay.give_key_back();
            overlay.hide();
            let handle = overlay.handle();
            cx.defer(move |cx| {
                let _gone = handle.update(cx, |panel, _, cx| panel.clear(cx));
            });
        }
        if return_focus_to_page && let Some(window) = window {
            self.focus_page(window, cx);
        }
        cx.notify();
    }

    /// Executes an item picked from the Windows App Menu overlay.
    pub(crate) fn run_win_menu_action(
        &mut self,
        action: MenuAction,
        window: &mut Window,
        cx: &mut Context<WindowView>,
    ) {
        self.close_win_menu(false, Some(window), cx);
        match action {
            MenuAction::Command { id, params } => {
                with_browser(&self.browser, cx, |b, cx| b.ui(id, params, cx));
                if id != "field.focus" {
                    self.focus_page(window, cx);
                }
            }
            MenuAction::FindOpen => {
                with_browser(&self.browser, cx, |b, cx| b.find_open(cx));
            }
            MenuAction::TogglePin => {
                with_browser(&self.browser, cx, |b, cx| b.toggle_pin(cx));
                self.focus_page(window, cx);
            }
            MenuAction::RenameTab(tab) => {
                crate::ui::field::begin_mode(&self.field, FieldMode::Rename(tab), window, cx);
            }
            MenuAction::OpenCard(kind) => {
                self.open_space_card(kind, window, cx);
            }
            MenuAction::Quit => {
                Browser::quit(&self.browser, cx);
            }
        }
    }

    // ---- the field and its suggestions ---------------------------------------------------

    fn on_field(&mut self, e: &FieldEvent, window: &mut Window, cx: &mut Context<WindowView>) {
        match e {
            FieldEvent::Edited(text) => self.suggest(text, cx),
            FieldEvent::Submit(text) => match self.chosen {
                Some(i) => self.pick(i, window, cx),
                None => self.submit(text, window, cx),
            },
            FieldEvent::Cancel | FieldEvent::FocusPage => {
                self.leave_field(cx);
                self.focus_page(window, cx);
            }
            FieldEvent::Up => self.choose(-1, cx),
            FieldEvent::Down => self.choose(1, cx),
            FieldEvent::Clicked => self.focus_field(Asked::Keep, window, cx),
        }
    }

    fn suggest(&mut self, text: &str, cx: &mut Context<WindowView>) {
        (self.lines, self.chosen) = crate::ui::field::suggest(&self.field, &self.browser, text, cx);
        self.sync_overlay(cx);
    }

    /// Moves the chosen line by `step` (wrapping; none chosen before goes to the first or last).
    fn choose(&mut self, step: isize, cx: &mut Context<WindowView>) {
        let n = self.lines.len();
        if n == 0 {
            return;
        }
        self.chosen = Some(match (self.chosen, step < 0) {
            (None, false) => 0,
            (None, true) => n - 1,
            (Some(i), false) => (i + 1) % n,
            (Some(i), true) => (i + n - 1) % n,
        });
        self.sync_overlay(cx);
    }

    /// Runs line `i` of the suggestions (Enter on a chosen line, or a click in the panel).
    pub fn pick(&mut self, i: usize, window: &mut Window, cx: &mut Context<WindowView>) {
        let Some(line) = self.lines.get(i).cloned() else {
            return;
        };
        let (id, params) = line.command();
        self.leave_field(cx);
        with_browser(&self.browser, cx, |b, cx| b.ui(id, params, cx));
        self.focus_page(window, cx);
    }

    fn submit(&mut self, text: &str, window: &mut Window, cx: &mut Context<WindowView>) {
        self.leave_field(cx);
        if !text.trim().is_empty() {
            with_browser(&self.browser, cx, |b, cx| {
                b.ui("field.submit", json!({ "text": text }), cx)
            });
        }
        self.focus_page(window, cx);
    }

    /// The field stops editing and the suggestions close.
    fn leave_field(&mut self, cx: &mut Context<WindowView>) {
        self.field.update(cx, |field, cx| field.end(cx));
        self.lines.clear();
        self.chosen = None;
        self.sync_overlay(cx);
        // The canvas that hides the suggestions window is part of the field, which may be off the
        // screen now (the sidebar folded): hide it here, and say it is hidden.
        self.hide_suggestions_window();
        // The keyboard goes back to the main window if the peek's panel has it.
        self.peek_give_keyboard_back();
    }

    fn hide_suggestions_window(&self) {
        if let Ok(overlay) = self.overlay.try_borrow()
            && let Some(panel) = overlay.as_ref()
            && panel.is_shown()
        {
            panel.hide();
        }
        if let Ok(mut place) = self.overlay_place.try_borrow_mut() {
            place.wanted = None;
            place.applied = Some(None);
        }
    }

    // ---- the peek of a folded sidebar -----------------------------------------------------

    /// What a pointer report asked: show or hide the overlay, and a timer to start.
    fn peek_after(&mut self, out: Outcome, cx: &mut Context<WindowView>) {
        if out.action != PeekAction::None {
            self.peek_sync(cx);
        }
        if out.start_timer {
            self.peek_timer(cx);
        }
    }

    /// While a dwell or a grace runs the pointer is asked for every `PEEK_POLL_MS` (a resting
    /// pointer sends no event); the timer ends by itself when nothing is pending, so an idle
    /// window has none.
    fn peek_timer(&mut self, cx: &mut Context<WindowView>) {
        let executor = cx.background_executor().clone();
        cx.spawn(
            async move |this: WeakEntity<WindowView>, cx: &mut AsyncApp| {
                loop {
                    executor.timer(Duration::from_millis(PEEK_POLL_MS)).await;
                    let keep = this
                        .update(cx, |view, cx| trampoline::guard(|| view.peek_tick(cx)))
                        .unwrap_or(false);
                    if !keep {
                        break;
                    }
                }
            },
        )
        .detach();
    }

    /// One timer report: where the pointer is now, asked of AppKit. True while more are due.
    fn peek_tick(&mut self, cx: &mut Context<WindowView>) -> bool {
        let Some(p) =
            self.with_host_value(|host| crate::platform::sys::window::pointer_in(host.ns_window()))
        else {
            self.peek
                .borrow_mut()
                .set_wanted(false, false, layout::SIDEBAR_W);
            return false;
        };
        let (action, keep) = self
            .peek
            .borrow_mut()
            .tick(p.x, p.y, p.inside, now_ms(self.clock));
        if action != PeekAction::None {
            self.peek_sync(cx);
        }
        keep
    }

    /// Makes the overlay what the machine says: on screen while it is shown (and wanted), hidden
    /// otherwise. Runs outside a frame (it resizes and orders windows).
    fn peek_sync(&mut self, cx: &mut Context<WindowView>) {
        let (shown, wanted) = {
            let reporter = self.peek.borrow();
            (reporter.peek.is_shown(), reporter.is_enabled())
        };
        if shown && wanted && PEEK_OVERLAY_ON && !self.peek_failed {
            self.peek_show(cx);
        } else {
            self.peek_hide(cx);
        }
    }

    fn peek_show(&mut self, cx: &mut Context<WindowView>) {
        if self.peek_overlay.is_none() {
            match self.open_peek_overlay(cx) {
                Ok(overlay) => self.peek_overlay = Some(overlay),
                Err(e) => {
                    // The plan's fallback, at run time: the edge is a strip to click from now on.
                    log(&format!("no peek panel: {e}"));
                    self.peek_failed = true;
                    self.peek.borrow_mut().peek.set_shown(false);
                    cx.notify();
                    return;
                }
            }
        }
        let width = f32_of(self.browser.read(cx).state().settings.sidebar_width);
        // Under the toolbar: its toggle and the traffic lights above stay in view and clickable.
        let (x, y, w, h) = peek_rect(self.peek_top, width, self.window_size.1);
        let rect = Bounds::new(point(px(x), px(y)), size(px(w), px(h)));
        let Some(overlay) = self.peek_overlay.as_ref() else {
            return;
        };
        overlay.show_at(rect);
        let handle = overlay.handle();
        // The suggestions panel stays over the peek where they overlap.
        let suggestions = self.overlay.try_borrow().ok();
        if let Some(Some(panel)) = suggestions.as_deref() {
            panel.raise();
        }
        // The panel is told its size and redrawn: the resize came from outside a frame.
        let _gone = handle.update(cx, |_, window, cx| {
            window.bounds_changed(cx);
            window.refresh();
        });
        self.peek_visible = true;
        cx.notify();
    }

    /// Closes the panel's window (the plan's Task 4 step 4: made on the next peek, so a window
    /// nobody sees holds no drawables or renderer buffers at idle). Closed after this update: the
    /// panel's own window may be in the middle of one (a click in it ended the peek).
    fn peek_hide(&mut self, cx: &mut Context<WindowView>) {
        // The panel's window goes, and a popover of the foot in it with it: the hold goes in the
        // machine too (L2), or the next peek of this sidebar would not close after the pointer
        // leaves. The panel is going, so a timer the machine owes is not wanted.
        let _timer = self.hold.foot_gone(&mut self.peek.borrow_mut());
        if let Some(overlay) = self.peek_overlay.take() {
            overlay.give_key_back();
            overlay.hide();
            cx.defer(move |cx| overlay.close(cx));
        }
        if self.peek_visible {
            self.peek_visible = false;
            cx.notify();
        }
    }

    /// The panel, made once: the sidebar's view in a child window, with its drawables limited as
    /// the other windows' are (it is hidden at idle, not closed).
    fn open_peek_overlay(&self, cx: &mut Context<WindowView>) -> Result<PeekOverlay, String> {
        let host = self.host.try_borrow().map_err(|e| e.to_string())?;
        let host = host.as_ref().ok_or("no native view")?;
        let panel = SidebarPanel {
            browser: self.browser.clone(),
            root: cx.weak_entity(),
            icons: self.icons.clone(),
            scroll: UniformListScrollHandle::new(),
            pin_scroll: ScrollHandle::new(),
            scroll_key: None,
        };
        Overlay::open(cx, host, move |window, cx| {
            limit_drawables(window);
            cx.new(|_| panel)
        })
        .map_err(|e| e.to_string())
    }

    // ---- the foot's popover and the keyboard (P5 review S4 H1, M3) ----------------------------

    /// A popover of the foot opened and has GPUI focus in its own window. AppKit's first responder
    /// is the window's to move, as for every GPUI text entry: the GPUI view in the main window, the
    /// panel made the key window in the peek. In the panel it also holds the peek out while the
    /// popover is open (else the panel, and the card with the name being typed in it, would go
    /// 400 ms after the pointer left). The address field holds nothing: it is the toolbar's, in the
    /// main window.
    fn foot_opened(&mut self, panel: bool) {
        match foot_keyboard(panel, self.peek_visible, self.peek_overlay.is_some()) {
            FootKeyboard::GpuiView => {
                self.with_host(|host| host.focus_gpui());
            }
            FootKeyboard::PanelKey => {
                if let Some(overlay) = self.peek_overlay.as_ref()
                    && !overlay.is_key()
                {
                    overlay.make_key();
                }
                self.hold.foot_opened(&mut self.peek.borrow_mut());
            }
            FootKeyboard::Nothing => {}
        }
    }

    /// The popover closed (or the panel stopped being the key window): the peek is not held out
    /// by it any more, and its grace starts if the pointer is away.
    fn foot_closed(&mut self, panel: bool, cx: &mut Context<WindowView>) {
        if !panel {
            return;
        }
        if self.hold.foot_gone(&mut self.peek.borrow_mut()) {
            self.peek_timer(cx);
        }
    }

    /// Search Tabs… (⌘K, P3e): the address field in its tabs mode (`field::begin_mode`).
    pub(crate) fn search_tabs(&mut self, window: &mut Window, cx: &mut Context<WindowView>) {
        crate::ui::field::begin_mode(&self.field, FieldMode::SearchTabs, window, cx);
    }

    /// ⌃Tab or ⌃⇧Tab (`back`, P3e): a step of the recent-tab switcher (`switcher::step`).
    pub(crate) fn recent_tab(
        &mut self,
        back: bool,
        window: &mut Window,
        cx: &mut Context<WindowView>,
    ) {
        let parts = crate::ui::switcher::Parts {
            browser: &self.browser,
            native: &self.host,
            icons: &self.icons,
        };
        crate::ui::switcher::step(&mut self.switcher, parts, back, window, cx);
    }

    /// A key, the timer or a loss of the keyboard during a switch (`switcher::input`).
    pub(crate) fn switcher_input(
        &mut self,
        input: crate::ui::switcher::Input,
        window: &mut Window,
        cx: &mut Context<WindowView>,
    ) {
        let parts = crate::ui::switcher::Parts {
            browser: &self.browser,
            native: &self.host,
            icons: &self.icons,
        };
        crate::ui::switcher::input(&mut self.switcher, parts, input, window, cx);
    }

    /// Clear Browsing Data… (⇧⌘⌫, P3e): the History page's Clear menu, which asks (`history::ask_clear`).
    pub(crate) fn ask_clear_history(&mut self, window: &mut Window, cx: &mut Context<WindowView>) {
        crate::ui::pages::history::ask_clear(&self.browser, &self.history, window, cx);
        // The menu's keys go to GPUI, whatever had the keyboard (a page's web view).
        self.with_host(|host| host.focus_gpui());
    }

    /// A menu item asked for the foot's card `kind` (`app::open_space_card`). The foot opens it
    /// where it is drawn; with no foot to draw it (the tabs are across the top, the sidebar is
    /// folded away or squeezed out) the person is told where to find it.
    pub(crate) fn open_space_card(
        &mut self,
        kind: CardKind,
        window: &mut Window,
        cx: &mut Context<WindowView>,
    ) {
        // At a limit a card that cannot succeed is not opened: the notice says so, as the refusal
        // would (P5 review M2: the foot hides its `+` and its `New Profile…` row there too).
        let full = space_forms::cap_notice(kind, self.browser.read(cx).state());
        if let Some(text) = full {
            with_browser(&self.browser, cx, |b, cx| {
                b.show_notice(notice::Notice::info(text), cx);
            });
            return;
        }
        let planned = self.planned(window, cx);
        let drawn = planned.plan.sidebar.is_some();
        match card_route(
            self.foot.is_some(),
            drawn,
            planned.plan.squeezed,
            self.peek_visible,
        ) {
            CardRoute::Foot => {
                let foot = self.foot.as_ref().and_then(WeakEntity::upgrade);
                if let Some(foot) = foot {
                    foot.update(cx, |foot, cx| foot.open_kind(kind, window, cx));
                }
            }
            CardRoute::Say(needs) => {
                with_browser(&self.browser, cx, |b, cx| {
                    b.show_notice(notice::Notice::info(needs.text()), cx);
                });
            }
        }
    }

    fn peek_give_keyboard_back(&self) {
        if let Some(overlay) = self.peek_overlay.as_ref() {
            overlay.give_key_back();
        }
    }

    fn with_host_value<R>(&self, f: impl FnOnce(&HostView) -> R) -> Option<R> {
        let host = self.host.try_borrow().ok()?;
        host.as_ref().map(f)
    }

    /// Gives the overlay the lines, and redraws this window (whose canvas shows or hides it).
    fn sync_overlay(&mut self, cx: &mut Context<WindowView>) {
        let handle = self
            .overlay
            .try_borrow()
            .ok()
            .and_then(|o| o.as_ref().map(Overlay::handle));
        if let Some(handle) = handle {
            let (lines, chosen) = (self.lines.clone(), self.chosen);
            let _gone = handle.update(cx, |panel, _, cx| {
                panel.lines = lines;
                panel.chosen = chosen;
                cx.notify();
            });
        }
        cx.notify();
    }

    // ---- the sidebar's width handle ---------------------------------------------------------

    /// A press on the handle: a drag begins; a double click puts the width back to the default.
    fn edge_pressed(&mut self, event: &MouseDownEvent, cx: &mut Context<WindowView>) {
        let drawn = self.sidebar_drawn;
        if let Some(width) =
            self.resize
                .press(event.click_count, f32::from(event.position.x), drawn)
        {
            self.set_sidebar_width(width, cx);
        }
        cx.notify();
    }

    fn edge_moved(&mut self, event: &MouseMoveEvent, cx: &mut Context<WindowView>) {
        let down = event.pressed_button == Some(MouseButton::Left);
        let (redraw, set) = self.resize.moved(f32::from(event.position.x), down);
        if let Some(width) = set {
            self.set_sidebar_width(width, cx);
        }
        if redraw {
            cx.notify();
        }
    }

    fn edge_released(&mut self, cx: &mut Context<WindowView>) {
        if let Some(width) = self.resize.release() {
            self.set_sidebar_width(width, cx);
        }
        cx.notify();
    }

    fn set_sidebar_width(&mut self, width: u32, cx: &mut Context<WindowView>) {
        with_browser(&self.browser, cx, |b, cx| {
            b.ui("window.setSidebarWidth", json!({ "width": width }), cx)
        });
    }
}

/// A navigation button of the toolbar or the sidebar's traffic row: `label`, running the command
/// `id`, on `hover` under the pointer.
pub(super) fn nav_button(
    browser: &Entity<Browser>,
    label: &'static str,
    id: &'static str,
    theme: Theme,
    hover: Rgba,
) -> impl IntoElement {
    let browser = browser.clone();
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(26.))
        .rounded(px(6.))
        .text_color(theme.ink_dim)
        .hover(|s| s.bg(hover))
        .on_mouse_down(MouseButton::Left, move |ev, _, cx| {
            let params = crate::ui::toolbar::click_params(id, ev.modifiers.shift, ev.modifiers.alt);
            with_browser(&browser, cx, |b, cx| b.ui(id, params, cx));
        })
        .child(label)
}

/// Back, forward and reload.
pub(super) fn nav_buttons(browser: &Entity<Browser>, theme: Theme, hover: Rgba) -> [AnyElement; 3] {
    [
        nav_button(browser, "\u{2039}", "tab.back", theme, hover).into_any_element(),
        nav_button(browser, "\u{203a}", "tab.forward", theme, hover).into_any_element(),
        nav_button(browser, "\u{21bb}", "tab.reload", theme, hover).into_any_element(),
    ]
}

/// The address field with the canvas that places the suggestions panel under it on every frame
/// while it has `rows` lines. The window builds it, and so does the peek's panel (the same
/// `Field` entity, in whichever window shows the sidebar).
pub(super) fn field_box(
    field: &Entity<Field>,
    overlay: SharedOverlay,
    place: SharedPlace,
    rows: usize,
) -> Div {
    div().relative().flex().flex_1().child(field.clone()).child(
        canvas(
            move |bounds, window, cx| {
                // The window's width keeps the panel inside it (`panel_bounds`).
                let window_w = window.viewport_size().width;
                trampoline::guard(|| want_overlay(&overlay, &place, bounds, rows, window_w, cx));
            },
            |_, (), _, _| {},
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full(),
    )
}

/// Where the suggestions panel should be. A frame decides it (`want_overlay`, from the field's
/// canvas prepaint); a task applies it after the frame (`apply_overlay`).
///
/// Why not in the frame: `Overlay::show_at` resizes the panel's NSWindow, and AppKit tells the
/// panel's GPUI view at once; GPUI then needs the `App`, which the main window's draw holds, so
/// the panel never learnt its new size and laid out at its old one (1×1 pt at first).
#[derive(Debug, Default)]
pub(super) struct OverlayPlace {
    /// What the latest frame wants: the panel's rect, or `None` to hide it.
    wanted: Option<Bounds<Pixels>>,
    /// What was applied last (`None` before the first time).
    applied: Option<Option<Bounds<Pixels>>>,
    /// A task to apply `wanted` is on its way.
    scheduled: bool,
}

pub(super) type SharedPlace = Rc<RefCell<OverlayPlace>>;

/// Where the suggestions panel goes for a field at `field` and `rows` lines in a window `window_w`
/// wide: right under the field, left-aligned to it, as wide as the field or `PANEL_MIN_W`, whichever
/// is more (the pill is narrower than a line of suggestions needs), and kept inside the window: no
/// wider than it, and moved left where its right edge would pass the window's (a narrow window with
/// the sidebar open puts the pill's left edge far enough right for the 420 point panel to leave the
/// window: P6 review layout L4).
fn panel_bounds(field: Bounds<Pixels>, rows: usize, window_w: Pixels) -> Bounds<Pixels> {
    let width = field.size.width.max(px(PANEL_MIN_W)).min(window_w);
    let left = field.left().min(window_w - width).max(px(0.));
    Bounds::new(
        point(left, field.bottom() + px(PANEL_GAP)),
        size(width, suggestions::panel_height(rows)),
    )
}

/// Records where the panel should be: right under the field (`field` is its bounds) with `rows`
/// lines, or hidden. Starts a task when that differs from what is applied, so a still window
/// starts none.
fn want_overlay(
    overlay: &SharedOverlay,
    place: &SharedPlace,
    field: Bounds<Pixels>,
    rows: usize,
    window_w: Pixels,
    cx: &mut App,
) {
    let wanted = (rows > 0).then(|| panel_bounds(field, rows, window_w));
    let Ok(mut p) = place.try_borrow_mut() else {
        return;
    };
    p.wanted = wanted;
    if p.applied == Some(wanted) || p.scheduled {
        return;
    }
    p.scheduled = true;
    drop(p);
    let (overlay, place) = (overlay.clone(), place.clone());
    cx.spawn(async move |cx: &mut AsyncApp| {
        trampoline::guard(|| apply_overlay(&overlay, &place, cx));
    })
    .detach();
}

/// Moves (or hides) the panel as the latest frame wanted. It runs outside any GPUI update, so the
/// panel's GPUI window takes its new size from AppKit's resize call; it is then told again
/// (`bounds_changed`) and redrawn, in case AppKit sent nothing (same frame size).
fn apply_overlay(overlay: &SharedOverlay, place: &SharedPlace, cx: &mut AsyncApp) {
    let wanted = {
        let Ok(mut p) = place.try_borrow_mut() else {
            return;
        };
        p.scheduled = false;
        p.applied = Some(p.wanted);
        p.wanted
    };
    let handle = {
        let Ok(overlay) = overlay.try_borrow() else {
            return;
        };
        let Some(panel) = overlay.as_ref() else {
            return;
        };
        match wanted {
            Some(rect) => panel.show_at(rect),
            None if panel.is_shown() => panel.hide(),
            None => {}
        }
        panel.handle()
    };
    if wanted.is_some() {
        let _gone = handle.update(cx, |_, window, cx| {
            window.bounds_changed(cx);
            window.refresh();
        });
    }
}

impl Render for WindowView {
    /// The window, drawn with the state pointed at it (`windows::InWindow`): here for what this view
    /// reads, and by the element for what the views in it read.
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (browser, id) = (self.browser.clone(), self.id);
        if !browser.read(cx).state().windows.contains(id) {
            // Closed, and still on screen for this frame: nothing, and above all not the page of the
            // window in front.
            return div().size_full().into_any_element();
        }
        let before = windows::look(&browser, id, cx);
        let child = self.draw(window, cx).into_any_element();
        windows::look_back(&browser, before, cx);
        windows::InWindow { browser, id, child }.into_any_element()
    }
}

impl WindowView {
    /// The whole of the window.
    fn draw(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = theme::chrome_theme(window.appearance(), self.browser.read(cx).state());
        // Where the parts go: the sidebar, the card with its toolbar, the lights' room (`layout`).
        // A full screen change resizes the window, so the next frame is planned again.
        let Planned {
            plan,
            size: window_size,
            left,
            full_screen,
        } = self.planned(window, cx);
        let radii = page_radii(plan.radius, NATIVE_PAGE_RADIUS_ON);
        if let Some(rect) = plan.sidebar {
            self.sidebar_drawn = rect.w;
        }
        // The field is the pill in the Left window's toolbar and the bar in the Top window's.
        let style = if left {
            FieldStyle::Pill
        } else {
            FieldStyle::Bar
        };
        self.field
            .update(cx, |field, cx| field.set_style(style, cx));

        // The peek of a folded sidebar: wanted while the sidebar is away from the layout. Whatever
        // changed since the overlay was placed (the sidebar came back, the window was resized) is
        // put right after this frame, not in it (it resizes and orders another window).
        let resized = self.window_size != window_size;
        self.window_size = window_size;
        self.peek_top = toolbar_bottom(&plan);
        // The sidebar is in the layout, or squeezed out (the window is too narrow for it): the peek
        // is for the person's fold only.
        let sidebar_shown = plan.sidebar.is_some() || plan.squeezed;
        // A window behind has no peek: its panel would draw the tabs of the one in front.
        let behind = self.browser.read(cx).behind();
        let wanted = !behind && peek_wanted(PEEK_OVERLAY_ON, self.peek_failed, left, sidebar_shown);
        let setting = f32_of(self.browser.read(cx).state().settings.sidebar_width);
        self.peek
            .borrow_mut()
            .set_wanted(wanted, full_screen, setting);
        if self.peek_visible && (!wanted || resized) {
            cx.defer_in(window, |this, _, cx| this.peek_sync(cx));
        }
        // The pill is not on any screen while the field is being edited (a blank tab, whose page has
        // a search box of its own: ⌘L and ⌘T land here; or a toolbar too narrow for it, which the
        // window's minimum keeps from happening): the edit ends and the page has the keyboard
        // (after this frame), which for a blank tab is the page's box.
        // A mode (Search Tabs, Rename) whose field lost the keyboard (a click in the new-tab page's
        // own box, another input) ends, and the keyboard stays where it went (P3e review F2).
        let field = self.field.read(cx);
        let mode_lost = field.mode_lost_keyboard(window);
        let pill = pill_state(
            self.browser.read(cx).state(),
            &plan,
            left,
            field.mode() != FieldMode::Address,
            field.is_editing(),
        );
        if mode_lost {
            cx.defer_in(window, |this, _, cx| {
                trampoline::guard(|| this.leave_field(cx));
            });
        } else if pill.hand_off {
            cx.defer_in(window, |this, window, cx| {
                trampoline::guard(|| {
                    this.leave_field(cx);
                    this.focus_page(window, cx);
                });
            });
        }

        // The asking pill waits while the address is being edited; a new agent ask, which runs out by
        // itself, ends the edit instead (once), as soon as the person has stopped typing.
        let ask = ask_bar::current(self.browser.read(cx));
        let editing = self.field.read(cx).is_editing();
        let new_ask = matches!(ask, Some(ask_bar::Ask::Agent(_))) && ask != self.agent_ask;
        let typing = new_ask && editing && self.browser.read(cx).person_busy();
        if new_ask && editing && !typing {
            cx.defer_in(window, |this, window, cx| {
                trampoline::guard(|| {
                    this.leave_field(cx);
                    this.focus_page(window, cx);
                });
            });
        }
        if !typing {
            self.agent_ask = ask;
        }

        // The bottom bar of the sidebar (P6): this window's view of it, made before the frame reads
        // the state (it needs the app mutably). It exists on every left-tabs window, with the flag
        // on or off (off: the downloads button alone), and None with the tabs across the top; with
        // the sidebar folded away it is kept (width 0), and a menu item that wants a card asks
        // `card_route` whether the sidebar is drawn.
        let root = cx.weak_entity();
        let foot = foot::entity(
            window,
            cx,
            &self.browser,
            root,
            plan.sidebar.map_or(0., |r| r.w),
            false,
        );
        self.foot = foot.as_ref().map(Entity::downgrade);
        let state = self.browser.read(cx).state();
        let loading = state.strip.selected_tab().is_some_and(|t| t.loading);
        // The sidebar changing Space (`space_motion`): this frame's pose, while one is playing, and
        // another frame asked for while it is (`Motion::is_busy`).
        let mode = if plan.sidebar.is_some() {
            motion_now(state)
        } else {
            SpaceMotion::None
        };
        let pose = self.motion.frame(
            Instant::now(),
            state.spaces.current(),
            mode,
            plan.sidebar.map_or(0., |r| r.w),
            &SpaceList(&state.spaces),
        );
        if self.motion.is_busy() {
            window.request_animation_frame();
        }
        let accent_of = |space: SpaceId| state.spaces.get(space).map_or(0, |s| s.accent);
        // The frame's colours for the current space (one call: nothing here mixes a colour), or
        // between two spaces' while the sidebar changes from one to the other.
        let colours = match pose.and_then(|p| p.colour) {
            Some(blend) => theme::blend_frame_colours(
                accent_of(blend.from),
                accent_of(blend.to),
                blend.t,
                theme.dark,
                theme.finish,
            ),
            None => theme::frame_colours(theme::current_accent(state), theme.dark, theme.finish),
        };
        // The name in the top row while it changes, and the wash of the new space's colour (Fade).
        let name_swap = pose.and_then(|p| p.name).map(|n| sidebar::NameSwap {
            old: state
                .spaces
                .get(n.from)
                .map(|s| s.name.clone())
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| "Emblem".to_owned()),
            t: n.t,
            way: n.way,
            roll: n.roll,
        });
        let wash = pose
            .and_then(|p| p.wash.zip(p.colour))
            .map(|(wash, blend)| {
                let (w, h) = window_size;
                let centre = (if wash.side > 0. { w } else { 0. }, h * 0.5);
                let radius = wash.radius * w;
                let colour = theme::frame_colours(accent_of(blend.to), theme.dark, theme.finish)
                    .sidebar_bottom;
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .overflow_hidden()
                    .child(
                        div()
                            .absolute()
                            .left(px(centre.0 - radius))
                            .top(px(centre.1 - radius))
                            .size(px(2. * radius))
                            .rounded_full()
                            .bg(colour.opacity(wash.alpha)),
                    )
            });
        // What is drawn on the card, the bars in it: the space's card and hairline, not the neutral
        // greys (the internal pages paint no ground: the slot's, the card, shows).
        let card_theme = theme::card_theme(window.appearance(), state);

        // The list scrolls to the selected tab when the selection or the tab count changes, and
        // on no other frame (`sidebar::scroll_step`).
        let pin_row = sidebar::pin_row_to_scroll(self.scroll_key, &state.strip);
        let (key, row) = sidebar::scroll_step(
            self.scroll_key,
            &state.strip,
            state.settings.flags.split_view,
        );
        self.scroll_key = Some(key);
        if let Some(pin_row) = pin_row {
            // GPUI takes the request in the block's prepaint, where the block's own size and
            // overflow are those of the frame before: on its first frame the request is spent on
            // nothing. Asked again on the next frame (and a frame drawn), it lands.
            self.pin_scroll.scroll_to_item(pin_row);
            let again = self.pin_scroll.clone();
            cx.on_next_frame(window, move |_, window, _| {
                again.scroll_to_item(pin_row);
                window.refresh();
            });
        }
        if let Some(row) = row {
            self.tab_scroll.scroll_to_item(row, ScrollStrategy::Nearest);
        }

        let ask_bar_at = ask_bar_place(&plan, left, window_size.0, state);

        let field_focused = self.field.read(cx).focus_handle().is_focused(window);
        let rows = if field_focused { self.lines.len() } else { 0 };
        let field = field_box(
            &self.field,
            self.overlay.clone(),
            self.overlay_place.clone(),
            rows,
        );
        let notice = self
            .browser
            .read(cx)
            .notice()
            .map(|n| notice::bar(n, card_theme, &self.browser));
        let update = self
            .browser
            .read(cx)
            .update_bar()
            .map(|shown| update_bar::bar(&shown, card_theme, &self.browser));
        let bookmarks_bar = bookmarks_bar::visible(state).then(|| self.bar.clone());
        let blocked = blocked_popups::bar(state, card_theme, &self.browser);
        // ADR-010: the selected tab's agent banner and the toolbar's indicator, in the chrome (never
        // in the page). The asks themselves are in the asking pill (`ask_bar`), below.
        let agents = self.browser.read(cx).agents();
        let person = state
            .strip
            .selected
            .is_some_and(|tab| self.browser.read(cx).person_uses(tab));
        let agent_banner = agent_sheet::banner(
            state.strip.selected,
            card_theme,
            &self.browser,
            agents,
            person,
        );
        let agent_indicator = agent_sheet::indicator(theme, &self.browser, agents);
        // What captures now (#80), before the agents' indicator: both have a **Stop**.
        let capturing = capture::indicator(state, theme, &self.browser);
        let trailing = (capturing.is_some() || agent_indicator.is_some()).then(|| {
            div()
                .flex()
                .flex_none()
                .items_center()
                .children(capturing)
                .children(agent_indicator)
                .into_any_element()
        });
        let asks = ask_bar::anchor(
            &self.browser,
            &self.host,
            ask_bar::Anchor {
                bar: ask_bar_at,
                trailing: trailing.is_some(),
                editing,
            },
        );
        // The page's ground is the card's in the Left window (the toolbar is its top), the page
        // colour in the Top one.
        let ground: Hsla = if left {
            colours.card
        } else {
            theme.page.into()
        };
        let page = page_slot(
            &self.browser,
            &self.host,
            &self.slot_focus,
            ground,
            radii,
            slot_page(
                state,
                theme,
                &self.browser,
                &self.history,
                &self.bookmarks,
                &self.settings,
                &self.welcome,
            ),
            SplitSlot::of(
                state,
                &self.divider,
                &self.newtab_drafts,
                SplitLook {
                    marker: theme.accent.into(),
                    ink_dim: theme.ink_dim.into(),
                    grip: colours.hairline,
                },
            ),
        );

        // "Pin or Unpin Tab" is answered here and only while a tab is selected: GPUI enables a menu
        // item exactly when somebody listens for its action.
        let can_pin = crate::app::can_pin(self.browser.read(cx).state());
        let renamable = self.browser.read(cx).state().strip.selected;
        let root = div()
            .size_full()
            .flex()
            .when(left, |d| d.bg(frame_gradient(&colours)))
            .when(!left, |d| d.bg(theme.chrome))
            .text_color(theme.ink)
            .when(can_pin, |d| {
                d.on_action(cx.listener(|this, _: &crate::menu::TogglePin, _, cx| {
                    trampoline::guard(|| {
                        with_browser(&this.browser, cx, |b, cx| b.toggle_pin(cx));
                    });
                }))
            })
            // "Rename Tab…" (P3e) likewise: only while a tab is selected, the field in its rename
            // mode for it.
            .when_some(renamable, |d, tab| {
                d.on_action(
                    cx.listener(move |this, _: &crate::menu::RenameTab, window, cx| {
                        trampoline::guard(|| {
                            crate::ui::field::begin_mode(
                                &this.field,
                                FieldMode::Rename(tab),
                                window,
                                cx,
                            );
                        });
                    }),
                )
            });
        if left {
            // The card: the toolbar, the bars and the page slot inside one point of padding for the
            // edge ring, with the frame around it as the plan leaves it (none on the sidebar side,
            // none at all in full screen). Where the page is not a card (full screen) there is no
            // padding and no overlay.
            let gaps = plan.gaps(window_size);
            // The card's top gap is the drag strip (above the toolbar).
            let top_strip = top_drag_height(&plan, window_size, left);
            let is_card = edge_width(plan.radius) > 0.;
            let weak = cx.weak_entity();
            let folded_menu = (cfg!(windows) && plan.sidebar.is_none()).then(|| {
                let weak_menu = weak.clone();
                let ax = gaps.left + 6.;
                let ay = gaps.top + layout::TOOLBAR_H + 4.;
                win_menu::compact_button(self.win_menu_open, theme, move |window, cx| {
                    let _gone = weak_menu.update(cx, |root, cx| {
                        root.toggle_win_menu(ax, ay, window, cx);
                    });
                })
            });
            let bar = plan.toolbar.map(|t| {
                toolbar::toolbar(
                    &self.browser,
                    &weak,
                    state,
                    theme,
                    &colours,
                    toolbar::Bar {
                        width: t.w,
                        inset: plan.toolbar_inset(),
                        drags: !full_screen,
                        maximized: window.is_maximized(),
                    },
                    toolbar::Slots {
                        leading: folded_menu,
                        field: (pill.shown && (behind || !ask_bar::covers_field()))
                            .then(|| field.into_any_element()),
                        trailing,
                    },
                )
            });
            let card = div()
                .relative()
                .flex()
                .flex_col()
                .flex_1()
                .min_h(px(0.))
                .p(px(edge_width(plan.radius)))
                .overflow_hidden()
                .rounded(px(plan.radius))
                .bg(colours.card)
                .when(is_card, |d| {
                    d.shadow(theme::card_shadows(theme.finish, theme.dark))
                })
                .children(bar)
                .children(agent_banner)
                .children(update)
                .children(notice)
                .children(bookmarks_bar)
                .children(blocked)
                .child(self.find.clone())
                .child(self.offer_list.clone())
                .child(page)
                .when(is_card, |d| {
                    d.child(card_overlay(
                        plan.radius,
                        theme::corner_colour(&colours, theme.finish, theme.dark),
                        colours.card_edge,
                    ))
                });
            // The sidebar fills its rect: the top row (the lights float over it, and it moves the
            // window), "+ New Tab", the pins, the tabs, the foot.
            let sidebar = plan.sidebar.map(|rect| {
                let mut parts = sidebar::parts(
                    state,
                    theme,
                    &self.browser,
                    &weak,
                    &self.icons,
                    &self.tab_scroll,
                    &self.pin_scroll,
                );
                parts.foot = foot::part(&foot);
                parts.motion = pose.and_then(|pose| {
                    let other = pose.other?;
                    Some(sidebar::Layers {
                        pose,
                        other: sidebar::other_layer(
                            state,
                            other.space,
                            theme,
                            &self.browser,
                            &weak,
                            &self.icons,
                        ),
                    })
                });
                // The header button opens the App Menu on both OSes (`D-01`): on Windows under the
                // top-left corner, on the Mac under the button, after the lights (where it was
                // drawn last frame).
                let weak_menu = weak.clone();
                let label = win_menu::header_label(state);
                parts.header = Some(match layout::Chrome::current() {
                    layout::Chrome::Windows => win_menu::header_button(
                        label,
                        name_swap,
                        self.win_menu_open,
                        theme,
                        move |window, cx| {
                            let _gone = weak_menu.update(cx, |root, cx| {
                                root.toggle_win_menu(6., win_menu::HEADER_ROW_H + 4., window, cx);
                            });
                        },
                    ),
                    layout::Chrome::Mac => {
                        let at = Rc::clone(&self.header_bounds);
                        sidebar::header_button_swapping(
                            "sidebar-header",
                            label,
                            name_swap,
                            self.win_menu_open,
                            theme,
                            Some(Rc::clone(&self.header_bounds)),
                            move |window, cx| {
                                let button = at.get();
                                let (ax, ay) =
                                    (f32::from(button.left()), f32::from(button.bottom()) + 4.);
                                let _gone = weak_menu.update(cx, |root, cx| {
                                    root.toggle_win_menu(ax, ay, window, cx);
                                });
                            },
                        )
                    }
                });
                sidebar::sidebar(
                    state,
                    theme,
                    parts,
                    sidebar::Frame {
                        width: rect.w,
                        chrome: layout::Chrome::current(),
                        traffic_room: plan.traffic_room,
                        drags: true,
                        corner: 0.,
                        top_row: true,
                    },
                )
            });
            // The handle on the sidebar's right edge: 5 points inside the sidebar, so it never lies
            // over the page. While it is held a transparent layer over the whole window takes the
            // moves and the release (the pointer passes over the page, a native view that would
            // keep them from GPUI), and the cursor stays a resize one.
            let handle = |cx: &mut Context<Self>| {
                div()
                    .id("sidebar-handle")
                    .absolute()
                    .top_0()
                    .right_0()
                    .h_full()
                    .w(px(HANDLE_W))
                    .cursor(CursorStyle::ResizeLeftRight)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(guarded(
                            |this: &mut WindowView,
                             event: &MouseDownEvent,
                             _: &mut Window,
                             cx: &mut Context<WindowView>| {
                                this.edge_pressed(event, cx)
                            },
                        )),
                    )
            };
            let sidebar = sidebar.map(|sidebar| {
                div()
                    .relative()
                    .flex_none()
                    .h_full()
                    .child(sidebar)
                    .child(handle(cx))
            });
            let drag_layer = self.resize.is_dragging().then(|| {
                div()
                    .id("sidebar-drag")
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .cursor(CursorStyle::ResizeLeftRight)
                    .on_mouse_move(cx.listener(guarded(
                        |this: &mut WindowView,
                         event: &MouseMoveEvent,
                         _: &mut Window,
                         cx: &mut Context<WindowView>| {
                            this.edge_moved(event, cx)
                        },
                    )))
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(guarded(
                            |this: &mut WindowView,
                             _: &MouseUpEvent,
                             _: &mut Window,
                             cx: &mut Context<WindowView>| {
                                this.edge_released(cx)
                            },
                        )),
                    )
                    .on_mouse_up_out(
                        MouseButton::Left,
                        cx.listener(guarded(
                            |this: &mut WindowView,
                             _: &MouseUpEvent,
                             _: &mut Window,
                             cx: &mut Context<WindowView>| {
                                this.edge_released(cx)
                            },
                        )),
                    )
            });
            root.flex_row()
                .children(sidebar)
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w(px(0.))
                        .h_full()
                        .when(top_strip > 0., |d| {
                            d.child(drag_area().flex_none().w_full().h(px(top_strip)))
                        })
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .flex_1()
                                .min_h(px(0.))
                                .pl(px(gaps.left))
                                .pt(px(gaps.top - top_strip))
                                .pr(px(gaps.right))
                                .pb(px(gaps.bottom))
                                .child(card),
                        ),
                )
                .children(drag_layer)
                .children(wash)
                .children(
                    edge_strip(
                        PEEK_OVERLAY_ON,
                        self.peek_failed,
                        left,
                        sidebar_shown,
                        full_screen,
                    )
                    .then(|| {
                        // The fallback of the peek: a strip at the left edge, inside the frame's gap (the
                        // page is a native view and would cover anything GPUI draws over it). A click
                        // brings the sidebar back, as ⌘S does.
                        let browser = self.browser.clone();
                        div()
                            .id("peek-edge")
                            .absolute()
                            .top_0()
                            .left_0()
                            .h_full()
                            .w(px(PEEK_EDGE))
                            .cursor(CursorStyle::PointingHand)
                            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                with_browser(&browser, cx, |b, cx| {
                                    b.ui("window.toggleSidebar", json!({}), cx)
                                });
                            })
                    }),
                )
                .child(asks)
        } else {
            // The strip across the top: the lights' room first, then the row, which moves the
            // window by its empty parts; under it the toolbar with the field.
            let tabs = tab_row(
                state,
                theme,
                &self.browser,
                cx.weak_entity(),
                &mut self.icons.borrow_mut(),
            );
            let room = if cfg!(windows) {
                let weak_menu = cx.weak_entity();
                Some(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .h(px(TOP_HEIGHT))
                        .pl(px(6.))
                        .pr(px(2.))
                        .child(win_menu::compact_button(
                            self.win_menu_open,
                            theme,
                            move |window, cx| {
                                let _gone = weak_menu.update(cx, |root, cx| {
                                    root.toggle_win_menu(6., TOP_HEIGHT + 2., window, cx);
                                });
                            },
                        ))
                        .into_any_element(),
                )
            } else {
                plan.traffic_room.map(|r| {
                    drag_area()
                        .flex_none()
                        .w(px(r.w))
                        .h(px(TOP_HEIGHT))
                        .into_any_element()
                })
            };
            let captions = crate::ui::win_caption::controls(theme, window.is_maximized());
            let toolbar = div()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(4.))
                .h(px(TOP_BAR_H))
                .px(px(8.))
                .bg(theme.chrome)
                .border_b_1()
                .border_color(if loading { theme.accent } else { theme.rule })
                .children(nav_buttons(&self.browser, theme, theme.tab_hover))
                .child(field)
                .children(trailing.map(|i| {
                    div()
                        .relative()
                        .flex_none()
                        .child(i)
                        .child(ask_bar::measure_trailing())
                }));
            root.flex_col()
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .border_b_1()
                        .border_color(theme.rule)
                        .children(room)
                        .child(tabs)
                        .children(captions),
                )
                .child(toolbar)
                .children(agent_banner)
                .children(update)
                .children(notice)
                .children(bookmarks_bar)
                .children(blocked)
                .child(self.find.clone())
                .child(self.offer_list.clone())
                .child(page)
                .child(asks)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A page with square corners (the tabs across the top; full screen).
    const SQUARE: Radii = Radii {
        gpui: 0.,
        native: 0.,
    };

    /// The ring around the card is part of the card: what is inside it is one point rounder-in.
    #[test]
    fn the_page_is_one_edge_smaller_than_the_card() {
        let r = page_radii(10., true);
        assert_eq!(
            r,
            Radii {
                gpui: 9.,
                native: 9.
            }
        );
        assert_eq!(edge_width(10.), 1.);
    }

    /// Full screen, and the tabs across the top: no card, no ring, no rounding.
    #[test]
    fn no_card_no_rounding() {
        assert_eq!(page_radii(0., true), SQUARE);
        assert_eq!(page_radii(0., false), SQUARE);
        assert_eq!(edge_width(0.), 0.);
        // A card too small for its ring does not go negative.
        assert_eq!(page_radii(0.5, true), SQUARE);
    }

    /// The plan's fallback is one switch: the native page square, the GPUI drawn parts rounded.
    #[test]
    fn rounding_the_native_page_is_one_switch() {
        let off = page_radii(10., false);
        assert_eq!(
            off,
            Radii {
                gpui: 9.,
                native: 0.
            }
        );
        assert_ne!(off, page_radii(10., true));
        // Both values of the helper are tested above, never the shipped value of the switch: the
        // fallback (`NATIVE_PAGE_RADIUS_ON = false`) is a one-line change that must leave this
        // suite green. Whatever the switch says, what GPUI draws stays rounded.
        assert_eq!(page_radii(10., NATIVE_PAGE_RADIUS_ON).gpui, 9.);
        assert!(page_radii(10., NATIVE_PAGE_RADIUS_ON).native <= 9.);
    }

    /// M2 and L5: the window cannot be made narrower than a sidebar, the gap and a card need, so
    /// an unfolded sidebar is never squeezed out by a resize; `open` asks AppKit for this size.
    #[test]
    fn the_window_has_a_minimum_the_layout_can_live_with() {
        let min = window_min_size();
        assert_eq!(
            min,
            size(px(layout::WINDOW_MIN_W), px(layout::WINDOW_MIN_H))
        );
        let plan = layout::plan(layout::Input {
            window: (f32::from(min.width), f32::from(min.height)),
            left: true,
            folded: false,
            full_screen: false,
            sidebar_w: layout::SIDEBAR_W,
            split: None,
        });
        assert!(!plan.squeezed && plan.sidebar.is_some(), "{plan:?}");
        assert!(plan.card.w >= layout::MIN_CARD_W, "{plan:?}");
    }

    /// The panel hangs under the field, left-aligned to it, and is at least `PANEL_MIN_W` wide: the
    /// pill can be narrower than a line of suggestions needs.
    #[test]
    fn the_suggestions_panel_is_left_aligned_to_the_field_and_at_least_420_wide() {
        let wide_window = px(1200.);
        let narrow = Bounds::new(point(px(8.), px(46.)), size(px(224.), px(28.)));
        let got = panel_bounds(narrow, 3, wide_window);
        assert_eq!(got.origin, point(px(8.), px(46. + 28. + PANEL_GAP)));
        assert_eq!(got.size.width, px(420.));
        assert_eq!(got.size.height, suggestions::panel_height(3));
        // A field wider than that keeps its own width (the strip across the top).
        let wide = Bounds::new(point(px(120.), px(46.)), size(px(700.), px(28.)));
        assert_eq!(panel_bounds(wide, 1, wide_window).size.width, px(700.));
        assert_eq!(panel_bounds(wide, 1, wide_window).origin.x, px(120.));
    }

    /// P6 review layout L4: the panel stays inside the window. At the window's minimum (520 pt) with
    /// the sidebar open the pill starts at x 328 and the 420 pt panel would end at 748: it is moved
    /// left to end at the window's edge; a window narrower than the panel gets a panel as wide as
    /// itself; and where it fits nothing moves. (Mutation: the clamp removed from `panel_bounds`.)
    #[test]
    fn the_suggestions_panel_never_leaves_the_window() {
        let pill = Bounds::new(point(px(328.), px(5.)), size(px(179.), px(26.)));
        let got = panel_bounds(pill, 4, px(520.));
        assert_eq!(got.size.width, px(420.));
        assert_eq!(got.origin.x, px(100.));
        assert_eq!(got.right(), px(520.));
        // Where it fits it is left-aligned to the pill, as before.
        let roomy = panel_bounds(pill, 4, px(748.));
        assert_eq!((roomy.origin.x, roomy.right()), (px(328.), px(748.)));
        let moved = panel_bounds(pill, 4, px(747.));
        assert_eq!(moved.right(), px(747.));
        // A window narrower than the panel: as wide as the window, at its left edge.
        let tiny = panel_bounds(pill, 4, px(300.));
        assert_eq!((tiny.origin.x, tiny.size.width), (px(0.), px(300.)));
        // Whatever the pill and the window: inside it, and under the pill.
        for window in [320., 520., 800., 1600.] {
            for at in [-50., 0., 100., 328., 700., 5000.] {
                let field = Bounds::new(point(px(at), px(5.)), size(px(179.), px(26.)));
                let got = panel_bounds(field, 2, px(window));
                assert!(
                    got.left() >= px(0.) && got.right() <= px(window),
                    "window {window}, pill at {at}: {got:?}"
                );
                assert_eq!(got.origin.y, field.bottom() + px(PANEL_GAP));
            }
        }
        // The canvas hands the panel the window's width on every frame.
        let source = production_source();
        assert!(source.contains("let window_w = window.viewport_size().width;"));
        assert!(source.contains("bounds, rows, window_w, cx"));
    }

    fn plan_of_chrome(
        left: bool,
        folded: bool,
        full_screen: bool,
        window: f32,
        chrome: layout::Chrome,
    ) -> layout::Plan {
        layout::plan_for(
            layout::Input {
                window: (window, 800.),
                left,
                folded,
                full_screen,
                sidebar_w: layout::SIDEBAR_W,
                split: None,
            },
            chrome,
        )
    }

    fn plan_of(left: bool, folded: bool, full_screen: bool, window: f32) -> layout::Plan {
        plan_of_chrome(left, folded, full_screen, window, layout::Chrome::Mac)
    }

    /// P6: the traffic lights are never hidden by the fold any more. The toolbar is always there to
    /// hold them, so the plan keeps their room in every state but full screen (where macOS has its
    /// own): wherever it has none, the lights are not there to hide. The window makes no call to
    /// hide them.
    #[test]
    fn the_lights_stay_with_a_folded_sidebar() {
        for (left, folded, width) in [
            (true, false, 1200.),
            (true, true, 1200.),
            (true, false, 480.),
            (true, true, 480.),
            (false, true, 1200.),
            (false, false, 1200.),
        ] {
            let plan = plan_of(left, folded, false, width);
            assert!(plan.traffic_room.is_some(), "{left} {folded} {width}");
        }
        assert!(plan_of(true, true, true, 1200.).traffic_room.is_none());
        let source = include_str!("window.rs");
        let production = &source[..source.find("#[cfg(test)]").unwrap()];
        assert!(
            !production.contains("set_traffic_lights_hidden"),
            "the window hides the lights again"
        );
    }

    /// P6 (integration): a blank tab shows the new-tab page, whose own search box takes the keyboard,
    /// so the window never starts in the pill (S3-1 asked the same for a pill nobody sees): `opened`
    /// hands the keyboard to the page, which is the new-tab page for a blank tab, and the field only
    /// by ⌘L and a click. P6 F1: with the tabs across the top and a blank tab the strip's field has
    /// it (`first_focus`, `opens_in_field`), because the page's box does not take it there.
    #[test]
    fn the_window_opens_with_the_page_holding_the_keyboard_never_the_pill() {
        let source = production_source();
        let opened = &source[source.find("    fn opened(").unwrap()..];
        let opened = &opened[..opened.find("    // ---- focus").unwrap()];
        assert!(
            !opened.contains("focus_field("),
            "`opened` must not put the keyboard in the pill: a blank tab's page takes it"
        );
        assert!(opened.contains("self.first_focus(window, cx);"), "{opened}");
        let first = &source[source.find("    fn first_focus(").unwrap()..];
        let first = &first[..first.find("    /// The find bar's field").unwrap()];
        assert!(first.contains("opens_in_field(left, new_tab_page_shown(state))"));
        assert!(first.contains("self.focus_page(window, cx);"), "{first}");
        // With the tabs on the left the page has it, blank or not; across the top only a blank tab
        // starts in the field (a page, loaded or the new-tab page, is the page's).
        assert!(!opens_in_field(true, true), "the new-tab page's own box");
        assert!(!opens_in_field(true, false));
        assert!(opens_in_field(false, true), "the strip's field wins");
        assert!(!opens_in_field(false, false));
    }

    /// P3e integration (ruling 6b): ⌘L in Search Tabs or Rename ends the mode and opens the address
    /// (Search's ⌘L always does); a click in the field, or a mode's own begin (`Clicked`), keeps
    /// the edit that has begun; an address edit is never restarted (what is typed stays).
    #[test]
    fn cmd_l_in_a_mode_opens_the_address_and_a_click_keeps_the_edit() {
        let rename = FieldMode::Rename(TabId(3));
        for asked in [Asked::Address, Asked::Keep] {
            for mode in [FieldMode::Address, FieldMode::SearchTabs, rename] {
                assert!(begins_address(false, mode, asked), "{asked:?} {mode:?}");
            }
            assert!(
                !begins_address(true, FieldMode::Address, asked),
                "{asked:?}"
            );
        }
        assert!(begins_address(true, FieldMode::SearchTabs, Asked::Address));
        assert!(begins_address(true, rename, Asked::Address));
        assert!(!begins_address(true, FieldMode::SearchTabs, Asked::Keep));
        assert!(!begins_address(true, rename, Asked::Keep));
        // The window's wiring: the engine's `FocusField` asks for the address, the field's
        // `Clicked` (`begin_mode` sends it) keeps the mode.
        let source = production_source();
        assert!(
            source.contains(
                "BrowserEvent::FocusField => this.focus_field(Asked::Address, window, cx),"
            )
        );
        assert!(
            source.contains("FieldEvent::Clicked => self.focus_field(Asked::Keep, window, cx),")
        );
    }

    /// The part of this file before its tests.
    fn production_source() -> &'static str {
        let source = include_str!("window.rs");
        &source[..source.find("#[cfg(test)]").unwrap_or(source.len())]
    }

    /// The live width follows the pointer from where the edge was and stays within the limits.
    #[test]
    fn dragging_the_edge_moves_it_by_the_pointers_travel_within_the_limits() {
        // From 240 at x = 240, 30 points right and 20 left.
        assert_eq!(drag_width(240., 240., 270.), 270.);
        assert_eq!(drag_width(240., 240., 220.), 220.);
        // A press inside the handle (x = 237) and no travel keeps the width.
        assert_eq!(drag_width(240., 237., 237.), 240.);
        // The limits: the narrowest, the widest.
        assert_eq!(drag_width(240., 240., 0.), layout::SIDEBAR_MIN);
        assert_eq!(drag_width(240., 240., 5000.), layout::SIDEBAR_MAX);
        // Not a number: the default, never NaN into the layout.
        assert_eq!(drag_width(240., 240., f32::NAN), layout::SIDEBAR_W);
        assert_eq!(drag_width(f32::NAN, 0., 10.), layout::SIDEBAR_W);
        assert_eq!(drag_width(240., f32::INFINITY, 10.), layout::SIDEBAR_W);
    }

    /// I3's central claim: a drag asks for one `window.setSidebarWidth`, on release, and none per
    /// move; a double click asks for the default at once and starts no drag.
    #[test]
    fn a_drag_of_the_edge_sends_one_command_on_release_and_none_per_move() {
        let mut edge = EdgeResize::default();
        assert_eq!(edge.press(1, 237., 240.), None);
        assert!(edge.is_dragging());
        // Many moves: the live width follows, no command.
        for x in [240., 260., 300., 340., 357.] {
            let (_, set) = edge.moved(x, true);
            assert_eq!(set, None, "{x}");
        }
        assert_eq!(edge.live, Some(360.));
        assert_eq!(edge.release(), Some(360));
        // After the release the live width is view state no more, and a second release is nothing.
        assert!(!edge.is_dragging());
        assert_eq!(edge.live, None);
        assert_eq!(edge.release(), None);
        // A press and release with no move sends nothing (a click on the handle).
        assert_eq!(edge.press(1, 237., 240.), None);
        assert_eq!(edge.release(), None);
        // A move with the button no longer down ends the drag with its one command.
        edge.press(1, 237., 240.);
        edge.moved(277., true);
        let (redraw, set) = edge.moved(300., false);
        assert!(redraw);
        assert_eq!(set, Some(280));
        assert!(!edge.is_dragging());
        // Moves with no drag do nothing.
        assert_eq!(edge.moved(500., true), (false, None));
        // A double click: the default at once, no drag left over.
        edge.press(1, 237., 320.);
        edge.moved(300., true);
        assert_eq!(edge.press(2, 237., 320.), Some(SIDEBAR_WIDTH_DEFAULT));
        assert_eq!(edge, EdgeResize::default());
    }

    /// One whole number of points goes to the command: the nearest, within the limits.
    #[test]
    fn the_width_sent_is_a_whole_number_within_the_limits() {
        assert_eq!(whole_width(240.), 240);
        assert_eq!(whole_width(300.4), 300);
        assert_eq!(whole_width(300.6), 301);
        assert_eq!(whole_width(100.), SIDEBAR_WIDTH_MIN);
        assert_eq!(whole_width(9000.), SIDEBAR_WIDTH_MAX);
        assert_eq!(whole_width(f32::NAN), SIDEBAR_WIDTH_DEFAULT);
        assert_eq!(whole_width(f32::INFINITY), SIDEBAR_WIDTH_DEFAULT);
        // The edges of the range are reached exactly.
        assert_eq!(whole_width(layout::SIDEBAR_MIN), SIDEBAR_WIDTH_MIN);
        assert_eq!(whole_width(layout::SIDEBAR_MAX), SIDEBAR_WIDTH_MAX);
    }

    /// The two paths of the peek: the overlay (hover shows it, no strip) and the fallback (a strip to
    /// click, no overlay), by the one switch and by an overlay that failed to open.
    #[test]
    fn the_peek_is_the_overlay_or_the_strip_never_both() {
        // Overlay on and working: wanted while the sidebar is away in Left mode; no strip.
        assert!(peek_wanted(true, false, true, false));
        assert!(!edge_strip(true, false, true, false, false));
        // The sidebar in the layout, or the tabs on top: neither.
        for (left, in_layout) in [(true, true), (false, false), (false, true)] {
            assert!(!peek_wanted(true, false, left, in_layout));
            assert!(!edge_strip(true, false, left, in_layout, false));
            assert!(!edge_strip(false, false, left, in_layout, false) || (left && !in_layout));
        }
        // Switched off: no overlay at all, a strip while the sidebar is away.
        assert!(!peek_wanted(false, false, true, false));
        assert!(edge_strip(false, false, true, false, false));
        // Full screen has no gap beside the card: no strip (⌘S only), a documented limit.
        assert!(!edge_strip(false, false, true, false, true));
        // An overlay that could not be opened falls back to the strip, at run time.
        assert!(!peek_wanted(true, true, true, false));
        assert!(edge_strip(true, true, true, false, false));
        // Never both, for any input.
        for bits in 0..16_u8 {
            let (a, b, c, d) = (bits & 1 != 0, bits & 2 != 0, bits & 4 != 0, bits & 8 != 0);
            for full_screen in [false, true] {
                assert!(
                    !(peek_wanted(a, b, c, d) && edge_strip(a, b, c, d, full_screen)),
                    "{bits}"
                );
            }
        }
    }

    /// P6: an edit ends only where the pill is not on any screen: the toolbar too narrow for it (or
    /// a Left window with no toolbar). ⌘S no longer takes the field away: the toolbar stays.
    #[test]
    fn an_edit_ends_only_where_the_pill_left_the_screen() {
        // Editing, tabs on the left, no pill: the field is nowhere.
        assert!(field_off_screen(true, true, false));
        // Not editing: nothing to end. The pill is there: nothing to end. The tabs on top: the
        // toolbar has the field whatever the width.
        assert!(!field_off_screen(false, true, false));
        assert!(!field_off_screen(true, true, true));
        assert!(!field_off_screen(true, false, false));
    }

    /// P6 / D-04 / B-05: the pill is on screen in every Left state at each OS's minimum width and
    /// above it, folded or not, and only a toolbar narrower than the pill's minimum hides it. Both
    /// macOS (520 pt) and Windows (600 pt open with 108 pt caption buttons, 520 pt folded) are
    /// tested on every OS.
    #[test]
    fn the_pill_is_on_screen_wherever_the_window_can_be() {
        for (chrome, open_min, folded_min) in [
            (layout::Chrome::Mac, 520_u16, 520_u16),
            (layout::Chrome::Windows, 600_u16, 520_u16),
        ] {
            for folded in [false, true] {
                let start = if folded { folded_min } else { open_min };
                for width in (start..2000_u16).step_by(11).map(f32::from) {
                    let plan = plan_of_chrome(true, folded, false, width, chrome);
                    assert!(
                        field_visible(&plan, true, false),
                        "{chrome:?} folded {folded} width {width}"
                    );
                }
            }
            // Only a squeezed-out window narrower than that loses it; the tabs on top never do.
            let tiny = plan_of_chrome(true, true, false, 330., chrome);
            assert!(!field_visible(&tiny, true, false), "{chrome:?}");
            assert!(field_visible(&tiny, false, false), "{chrome:?}");
        }
    }

    /// P6 (plan decision 1, the reference): on the new-tab page the toolbar draws no pill (the page's
    /// own search box is the address field there), in the Left window at every width; the Top
    /// window's bar is always there. Tested for both macOS and Windows chrome.
    #[test]
    fn the_new_tab_page_has_no_pill_in_the_toolbar() {
        for (chrome, open_min) in [(layout::Chrome::Mac, 520.), (layout::Chrome::Windows, 600.)] {
            for folded in [false, true] {
                let min = if folded { 520. } else { open_min };
                for width in [min, 800., 1400.] {
                    let plan = plan_of_chrome(true, folded, false, width, chrome);
                    assert!(
                        field_visible(&plan, true, false),
                        "{chrome:?} {folded} {width}"
                    );
                    assert!(
                        !field_visible(&plan, true, true),
                        "{chrome:?} {folded} {width}"
                    );
                }
            }
        }
        let plan = plan_of(false, false, false, 1000.);
        assert!(field_visible(&plan, false, true), "the Top bar stays");
        // A pill that is not shown cannot be edited: ⌘L on a blank tab hands the keyboard on to the
        // page's search box (`field_off_screen`).
        assert!(field_off_screen(
            true,
            true,
            field_visible(&plan_of(true, false, false, 800.), true, true)
        ));
    }

    /// P6: the peek's panel hangs from under the toolbar and never starts off the window.
    #[test]
    fn the_peek_panel_hangs_under_the_toolbar() {
        assert_eq!(peek_panel_top(38., 800.), 38.);
        assert_eq!(peek_panel_top(0., 800.), 0.);
        assert_eq!(peek_panel_top(5000., 800.), 799.);
        assert_eq!(peek_panel_top(-3., 800.), 0.);
        assert_eq!(peek_panel_top(f32::NAN, 800.), 0.);
        assert_eq!(peek_panel_top(38., f32::NAN), 0.);
        // The plan's own: the toolbar's bottom edge, with the card's top gap above it.
        let plan = plan_of(true, true, false, 1200.);
        let bottom = toolbar_bottom(&plan);
        assert_eq!(bottom, layout::CARD_TOP_GAP + layout::TOOLBAR_H);
        assert_eq!(peek_panel_top(bottom, 800.), bottom);
    }

    /// P6 review layout M3: the rectangle `peek_show` gives the panel starts under the toolbar, not at
    /// the window's top, where it would cover the traffic lights and the toggle the person clicks to
    /// unfold the sidebar; it keeps its width and reaches the window's bottom. `peek_show` uses
    /// `peek_rect` with the toolbar's bottom that `render` leaves in `peek_top`.
    /// (Mutations: `peek_rect` with a top of 0; `peek_show` with `let top = 0.`.)
    #[test]
    fn the_peek_panel_rect_starts_below_the_toolbar_and_the_window_uses_it() {
        let plan = plan_of(true, true, false, 1200.);
        let bottom = toolbar_bottom(&plan);
        let (x, y, w, h) = peek_rect(bottom, 208., 800.);
        assert_eq!((x, w), (0., 208.));
        assert!(y > 0., "the panel starts at the window's top");
        assert_eq!(y, layout::CARD_TOP_GAP + layout::TOOLBAR_H);
        assert_eq!(y + h, 800., "it reaches the window's bottom");
        // The lights and the toggle are above it.
        assert!(y >= layout::TOOLBAR_H);
        // A window too short for it still gets a panel of a point; no toolbar, the top.
        let (_, y, _, h) = peek_rect(bottom, 208., 20.);
        assert!(y <= 19. && h >= 1.);
        let none = layout::plan(layout::Input {
            window: (1200., 10.),
            left: true,
            folded: true,
            full_screen: false,
            sidebar_w: 208.,
            split: None,
        });
        assert_eq!(toolbar_bottom(&none), 0.);
        // The window: `render` keeps the toolbar's bottom, `peek_show` places the panel by it.
        let source = production_source();
        assert!(source.contains("self.peek_top = toolbar_bottom(&plan);"));
        let show = &source[source.find("    fn peek_show(").unwrap()..];
        let show = &show[..show.find("    /// Closes the panel's window").unwrap()];
        assert!(
            show.contains("peek_rect(self.peek_top, width, self.window_size.1)"),
            "{show}"
        );
        assert!(!show.contains("let top = 0."), "{show}");
    }

    /// A blank tab, as the engine makes it (P6 F3): no address, no view, `Life::Record`. What the
    /// blank-tab tests below select.
    fn blank_state() -> BrowserState {
        let tab = emblem_domain::Tab::new(TabId(1), emblem_primitives::Millis(0));
        assert!(tab.is_blank());
        BrowserState {
            strip: emblem_domain::Strip {
                tabs: vec![tab],
                selected: Some(TabId(1)),
                ..emblem_domain::Strip::default()
            },
            ..BrowserState::default()
        }
    }

    /// #29: with the setting off a window opens in the middle of the screen, as it always did, so
    /// no place of it is written to the session.
    #[test]
    fn a_windows_place_is_kept_only_with_several_windows() {
        let source = include_str!("window.rs");
        let moved = &source[source
            .find("    fn moved(&mut self, window: &mut Window")
            .unwrap()..];
        let moved = &moved[..moved.find("\n    }\n").unwrap()];
        let off = moved.find(".settings.flags.several_windows {\n            return;");
        assert!(
            moved.contains("if !self.browser.read(cx).state()"),
            "{moved}"
        );
        assert!(
            off.unwrap() < moved.find("this.keep_place(").unwrap(),
            "{moved}"
        );
    }

    #[test]
    fn a_windows_title_is_its_pages_only_with_several_windows_and_never_a_private_one() {
        let mut state = loaded_state();
        if let Some(tab) = state.strip.tabs.first_mut() {
            tab.title = " Rust ".to_owned();
        }
        assert_eq!(window_title(&state), "Emblem");
        state.settings.flags.several_windows = true;
        assert_eq!(window_title(&state), "Rust");
        if let Some(tab) = state.strip.tabs.first_mut() {
            tab.private = true;
        }
        assert_eq!(window_title(&state), "Emblem");
        assert_eq!(window_title(&BrowserState::default()), "Emblem");
    }

    /// A tab showing a page: an address and a live view.
    fn loaded_state() -> BrowserState {
        let mut state = blank_state();
        let tab = &mut state.strip.tabs[0];
        tab.url = emblem_primitives::SiteUrl::parse("https://a.example/").ok();
        tab.life = Life::Active;
        tab.surface = Some(SurfaceId(1));
        state
    }

    /// P6 review layout M2: ⌘L and ⌘T on a blank tab. The engine asks for the field, the field
    /// begins editing, and the pill is not drawn (the new-tab page has a search box of its own): the
    /// edit is handed to the page. `pill_state` is the decision, from the state: editing a blank tab
    /// in the Left window hands off; a loaded page keeps its pill and the edit; the tabs across the
    /// top keep their field on a blank tab too; a toolbar too narrow for the pill hands off.
    /// (Mutations: `new_tab_page_shown` returning false; `hand_off` always false.)
    #[test]
    fn editing_the_pill_of_a_blank_tab_hands_the_keyboard_to_the_page() {
        let plan = plan_of(true, false, false, 1000.);
        // A blank tab: the pill is not shown, and an edit of it is handed on.
        let blank = blank_state();
        assert!(new_tab_page_shown(&blank));
        let editing = pill_state(&blank, &plan, true, false, true);
        assert_eq!(
            editing,
            PillState {
                shown: false,
                hand_off: true
            }
        );
        // Not editing: nothing to hand off, the pill is still not drawn.
        assert_eq!(
            pill_state(&blank, &plan, true, false, false),
            PillState {
                shown: false,
                hand_off: false
            }
        );
        // A loaded page: the pill is there and the edit stays.
        let loaded = loaded_state();
        assert!(!new_tab_page_shown(&loaded));
        assert_eq!(
            pill_state(&loaded, &plan, true, false, true),
            PillState {
                shown: true,
                hand_off: false
            }
        );
        // The tabs across the top: the strip's field is always on screen, blank tab or not.
        let top = plan_of(false, false, false, 1000.);
        assert_eq!(
            pill_state(&blank, &top, false, false, true),
            PillState {
                shown: true,
                hand_off: false
            }
        );
        // A toolbar too narrow for the pill, on a loaded page: handed on all the same.
        let tiny = plan_of(true, true, false, 330.);
        assert_eq!(
            pill_state(&loaded, &tiny, true, false, true),
            PillState {
                shown: false,
                hand_off: true
            }
        );
        // P3e review F7: in a mode (Search Tabs, Rename) the pill is shown on the new-tab page and
        // the edit stays; a toolbar too narrow for the pill still hands it off, mode or not.
        assert_eq!(
            pill_state(&blank, &plan, true, true, true),
            PillState {
                shown: true,
                hand_off: false
            }
        );
        assert_eq!(
            pill_state(&loaded, &tiny, true, true, true),
            PillState {
                shown: false,
                hand_off: true
            }
        );
        assert_eq!(
            pill_state(&blank, &tiny, true, true, true),
            PillState {
                shown: false,
                hand_off: true
            }
        );
        // No tab at all: no page, so the pill (which shows the placeholder) is drawn.
        let mut none = blank_state();
        none.strip.selected = None;
        assert!(!new_tab_page_shown(&none));
    }

    /// The same, at the call: `render` asks `pill_state` once, defers the hand-off when it says so
    /// (the edit ends, the page has the keyboard, after the frame) and gives the toolbar the field
    /// only when the pill is shown. (Mutations: the `if pill.hand_off` block deleted; the toolbar
    /// handed `Some(field)` always.)
    #[test]
    fn render_hands_the_keyboard_on_and_draws_the_pill_by_pill_state() {
        let source = production_source();
        let render = &source[source.find("impl Render for WindowView").unwrap()..];
        assert_eq!(render.matches("pill_state(").count(), 1);
        let hand = &render[render.find("if pill.hand_off {").unwrap()..];
        let hand = &hand[..hand.find("\n        }\n").unwrap()];
        assert!(hand.contains("cx.defer_in(window,"), "{hand}");
        assert!(hand.contains("this.leave_field(cx);"), "{hand}");
        assert!(hand.contains("this.focus_page(window, cx);"), "{hand}");
        let squeezed: String = render.split_whitespace().collect();
        assert!(
            squeezed.contains(
                "field:(pill.shown&&(behind||!ask_bar::covers_field())).then(||field.into_any_element()),"
            ),
            "the toolbar must be handed the field only where the pill is shown, and not under a question"
        );
        assert!(!render.contains("Some(field.into_any_element())"));
    }

    fn selection(tab: Option<u64>, space: u64) -> Selection {
        Selection {
            tab: tab.map(TabId),
            space: SpaceId::from_raw(space),
        }
    }

    /// B3 pass, F2: "Rename Tab…" and "Pin or Unpin Tab" went grey when the keyboard was left on a page
    /// that is no longer drawn (the new-tab box, a Settings search box) and another tab's row was
    /// clicked. When the selection moves and no edit of the field is going, the keyboard is given to
    /// the page that is up. (Mutation: `focus_is_orphaned` always false.)
    #[test]
    fn the_keyboard_is_given_to_the_page_when_the_selection_moves_off_a_page_that_had_it() {
        let before = selection(Some(4), 1);
        assert!(
            focus_is_orphaned(false, before, selection(Some(5), 1)),
            "another tab's row"
        );
        assert!(
            focus_is_orphaned(false, before, selection(None, 1)),
            "the last tab closed"
        );
        assert!(
            focus_is_orphaned(false, before, selection(Some(4), 2)),
            "another space"
        );
        assert!(
            !focus_is_orphaned(false, before, before),
            "nothing moved: leave the focus alone"
        );
        assert!(
            !focus_is_orphaned(true, before, selection(Some(5), 1)),
            "an edit that is going is `edit_is_stale`'s"
        );
        let source = include_str!("window.rs");
        let changed = &source[source.find("    fn browser_changed(").unwrap()..];
        let changed = &changed[..changed
            .find("    /// The window's first keyboard focus")
            .unwrap()];
        assert!(
            changed.contains(
                "} else if focus_is_orphaned(self.field.read(cx).is_editing(), self.selection, now) {"
            ),
            "{changed}"
        );
    }

    /// P6 review layout M1: an edit of the pill that began on one tab is stale on another, and on the
    /// same tab in another space; only an edit can be stale. (Mutation: `edit_is_stale` ignoring the
    /// selection: `editing && false`.)
    #[test]
    fn an_edit_is_stale_when_the_selected_tab_or_space_is_not_the_one_it_began_on() {
        let began = selection(Some(4), 1);
        assert!(!edit_is_stale(true, began, began), "the same selection");
        assert!(
            edit_is_stale(true, began, selection(Some(5), 1)),
            "⌘W, ⌘1-9, Ctrl-Tab"
        );
        assert!(
            edit_is_stale(true, began, selection(None, 1)),
            "the last tab closed"
        );
        assert!(
            edit_is_stale(true, began, selection(Some(4), 2)),
            "another space"
        );
        assert!(edit_is_stale(
            true,
            selection(None, 1),
            selection(Some(4), 1)
        ));
        // Not editing: nothing to end.
        assert!(!edit_is_stale(false, began, selection(Some(5), 2)));
        // The state's selection is the strip's selected tab and the current space.
        let state = blank_state();
        assert_eq!(selection_of(&state).tab, Some(TabId(1)));
        assert_eq!(selection_of(&state).space, state.spaces.current());
        let mut other = blank_state();
        other.strip.selected = None;
        assert_ne!(selection_of(&state), selection_of(&other));
    }

    /// The one function: the browser observer calls `browser_changed`, which ends a stale edit
    /// (the field and its suggestions: `leave_field`) and gives the page the keyboard; `focus_field`
    /// records where an edit begins, because ⌘T changes the selection in the same settle that asks
    /// for the field, and that is not a stale edit. (Mutations: the observer not calling
    /// `browser_changed`; `focus_field` not recording the selection.)
    #[test]
    fn the_browser_observer_ends_a_stale_edit_and_an_edit_begins_on_the_current_selection() {
        let source = production_source();
        let observer = &source[source.find("cx.observe_in(&browser, window,").unwrap()..];
        let observer = &observer[..observer.find("cx.subscribe_in(&browser").unwrap()];
        assert!(
            observer.contains("this.browser_changed(&browser, window, cx)"),
            "{observer}"
        );
        let changed = &source[source.find("    fn browser_changed(").unwrap()..];
        let changed = &changed[..changed
            .find("    /// The window's first keyboard focus")
            .unwrap()];
        assert!(
            changed
                .contains("edit_is_stale(self.field.read(cx).is_editing(), self.selection, now)"),
            "{changed}"
        );
        assert!(changed.contains("self.leave_field(cx);"), "{changed}");
        assert!(
            changed.contains("self.focus_page(window, cx);"),
            "{changed}"
        );
        assert!(changed.contains("self.selection = now;"), "{changed}");
        assert!(
            changed.contains("prune_pages("),
            "the observer's old work stays"
        );
        let focus = &source[source.find("    fn focus_field(").unwrap()..];
        let focus = &focus[..focus.find("    /// Every browser change").unwrap()];
        assert!(
            focus.contains("self.selection = selection_of(self.browser.read(cx).state());"),
            "{focus}"
        );
        // `leave_field` is what closes the suggestions with the edit.
        let leave = &source[source.find("    fn leave_field(").unwrap()..];
        let leave = &leave[..leave.find("    fn hide_suggestions_window").unwrap()];
        assert!(leave.contains("field.end(cx)") && leave.contains("self.lines.clear();"));
    }

    /// H1 and P6: the Left window has a strip across the top of the card that moves it in every state
    /// but full screen (where macOS owns the window), as high as the card's top gap; the toolbar's
    /// empty parts and the sidebar's top row move it too. The Top window has its own strip.
    #[test]
    fn the_left_window_always_has_a_part_that_moves_it_except_in_full_screen() {
        for (folded, width) in [(false, 1200.), (true, 1200.), (false, 480.), (true, 480.)] {
            for sidebar_w in [180., 240., 420.] {
                let plan = layout::plan(layout::Input {
                    window: (width, 800.),
                    left: true,
                    folded,
                    full_screen: false,
                    sidebar_w,
                    split: None,
                });
                let strip = top_drag_height(&plan, (width, 800.), true);
                assert!(strip >= 3., "folded {folded}, width {width}: {strip}");
                // The strip is the card's gap, so the card does not move down for it.
                assert_eq!(strip, plan.card.y, "folded {folded}, width {width}");
            }
        }
        // Full screen: no gap, no strip (the window is not moved there); Top: its own strip.
        let full = layout::plan(layout::Input {
            window: (1200., 800.),
            left: true,
            folded: true,
            full_screen: true,
            sidebar_w: 240.,
            split: None,
        });
        assert_eq!(top_drag_height(&full, (1200., 800.), true), 0.);
        let top = layout::plan(layout::Input {
            window: (1200., 800.),
            left: false,
            folded: false,
            full_screen: false,
            sidebar_w: 240.,
            split: None,
        });
        assert_eq!(top_drag_height(&top, (1200., 800.), false), 0.);
    }

    /// L7b: `open` hands the window the minimum size and the titlebar the layout relies on.
    #[test]
    fn the_browser_window_opens_with_its_minimum_size_and_its_own_titlebar() {
        let options = window_options(Bounds::new(
            point(px(0.), px(0.)),
            size(px(1200.), px(800.)),
        ));
        assert_eq!(options.window_min_size, Some(window_min_size()));
        assert!(options.app_owns_titlebar_drag);
        assert!(options.titlebar.is_some_and(|t| t.appears_transparent));
    }

    /// The window moves only when the pointer moves with the left button held, after a press on a
    /// drag area (a stale arm cannot make a hover drag the window).
    #[test]
    fn a_drag_needs_a_press_here_and_the_button_still_down() {
        assert!(drag_should_start(true, Some(MouseButton::Left)));
        assert!(!drag_should_start(false, Some(MouseButton::Left)));
        assert!(!drag_should_start(true, None));
        assert!(!drag_should_start(true, Some(MouseButton::Right)));
    }

    // ---- P5 review S4 M3: a popover of the foot holds the peek out ---------------------------------

    /// P6: only a popover of the foot holds the peek out. The address field is the toolbar's, in
    /// the main window, and holds nothing: focusing it (⌘L, a click) neither keeps the sidebar out
    /// nor lets go of anything, and there is no way to ask the hold to take it.
    #[test]
    fn only_a_foot_popover_holds_the_peek_out_and_the_field_holds_nothing() {
        let mut hold = PeekHold::default();
        assert!(!hold.held());
        let mut r = Reporter::new(240.);
        r.set_wanted(true, false, 240.);
        hold.foot_opened(&mut r);
        assert!(hold.held());
        let _timer = hold.foot_gone(&mut r);
        assert!(!hold.held());
        // The window's source has no field hold left.
        let source = include_str!("window.rs");
        let production = &source[..source.find("#[cfg(test)]").unwrap()];
        for gone in [
            "hold.field_focused",
            "field_left",
            "hold.field",
            "peek_take_keyboard",
        ] {
            assert!(!production.contains(gone), "{gone}");
        }
    }

    /// The machine, driven as the window drives it: with a popover open the pointer can leave the
    /// panel and the sidebar stays; when the popover closes the grace starts and it goes.
    #[test]
    fn a_peek_with_a_popover_open_stays_after_the_pointer_leaves_and_goes_when_it_closes() {
        use crate::ui::peek::PEEK_GRACE_MS;
        let mut r = Reporter::new(240.);
        r.set_wanted(true, false, 240.);
        // Out: the pointer rested at the edge, and the dwell ran.
        assert_eq!(r.report(400., 100., true, 0).action, PeekAction::None);
        assert_eq!(r.report(2., 100., true, 100).action, PeekAction::None);
        assert_eq!(
            r.report(2., 100., true, 100 + crate::ui::peek::PEEK_DWELL_MS)
                .action,
            PeekAction::Show
        );
        // The person opens a card in the panel (`foot_opened`): the hold goes on.
        let mut hold = PeekHold::default();
        hold.foot_opened(&mut r);
        assert!(hold.held());
        // The pointer goes to the page and stays there far longer than the grace.
        let t = 5_000;
        assert_eq!(r.report(600., 100., true, t).action, PeekAction::None);
        for step in 1..=10 {
            let out = r.report(600., 100., true, t + step * PEEK_GRACE_MS);
            assert_eq!(
                out.action,
                PeekAction::None,
                "step {step}: held by the card"
            );
        }
        assert!(r.peek.is_shown());
        // The card closes (`foot_closed`): the grace starts, and the sidebar goes after it.
        let later = t + 20 * PEEK_GRACE_MS;
        let _timer = hold.foot_gone(&mut r);
        assert!(!hold.held());
        assert_eq!(r.report(600., 100., true, later).action, PeekAction::None);
        assert_eq!(
            r.report(600., 100., true, later + PEEK_GRACE_MS).action,
            PeekAction::Hide
        );
    }

    /// Without the hold (the old behaviour) the same walk loses the panel after the grace: this is
    /// what the test above would catch.
    #[test]
    fn a_peek_without_a_hold_goes_after_the_grace() {
        use crate::ui::peek::PEEK_GRACE_MS;
        let mut r = Reporter::new(240.);
        r.set_wanted(true, false, 240.);
        r.report(400., 100., true, 0);
        r.report(2., 100., true, 100);
        r.report(2., 100., true, 100 + crate::ui::peek::PEEK_DWELL_MS);
        r.report(600., 100., true, 5_000);
        assert_eq!(
            r.report(600., 100., true, 5_000 + PEEK_GRACE_MS).action,
            PeekAction::Hide
        );
    }

    /// P5 review L2: when the panel goes while a popover is open in it (⌘S folds the sidebar back
    /// into the layout, the flag turns off, the panel's window closes), the hold is let go of in the
    /// MACHINE too. Its own `field_focused` flag used to stay set, and the next peek of this sidebar
    /// then did not close when the pointer left it.
    #[test]
    fn a_peek_after_a_panel_that_went_with_a_card_open_closes_when_the_pointer_leaves() {
        use crate::ui::peek::{PEEK_DWELL_MS, PEEK_GRACE_MS};
        let mut r = Reporter::new(240.);
        r.set_wanted(true, false, 240.);
        r.report(400., 100., true, 0);
        r.report(2., 100., true, 100);
        assert_eq!(
            r.report(2., 100., true, 100 + PEEK_DWELL_MS).action,
            PeekAction::Show
        );
        let mut hold = PeekHold::default();
        hold.foot_opened(&mut r);
        // ⌘S: the sidebar is in the layout again (the peek is not wanted), `peek_hide` runs.
        r.set_wanted(false, false, 240.);
        hold.foot_gone(&mut r);
        assert!(!hold.held());
        // ⌘S again folds it: the peek is wanted. The pointer rests at the edge: it shows...
        r.set_wanted(true, false, 240.);
        r.report(400., 100., true, 10_000);
        r.report(2., 100., true, 10_100);
        assert_eq!(
            r.report(2., 100., true, 10_100 + PEEK_DWELL_MS).action,
            PeekAction::Show
        );
        // ...and goes after the grace once the pointer has left it (it used to stay for good).
        let t = 20_000;
        assert_eq!(r.report(600., 100., true, t).action, PeekAction::None);
        assert_eq!(
            r.report(600., 100., true, t + PEEK_GRACE_MS).action,
            PeekAction::Hide
        );
    }

    /// The writer of the hold keeps the machine's flag in step with it: a popover is one flag, and
    /// the machine's is its `held()`.
    #[test]
    fn the_hold_pushes_itself_into_the_machine() {
        let mut r = Reporter::new(240.);
        r.set_wanted(true, false, 240.);
        // A sidebar that is out with the pointer off it: the grace is owed.
        r.peek.set_shown(true);
        r.report(600., 100., true, 0);
        assert!(r.peek.pending());
        let mut hold = PeekHold::default();
        hold.foot_opened(&mut r);
        assert!(!r.peek.pending(), "the card holds the peek out");
        // The hold goes: the machine's flag is clear and the grace is owed again.
        let _timer = hold.foot_gone(&mut r);
        assert!(!hold.held());
        assert!(
            r.peek.pending(),
            "a stale flag in the machine keeps the grace from starting"
        );
    }

    /// Source: each place the window lets the hold go or takes it goes through `PeekHold`'s methods
    /// (which push into the machine), and `peek_hide` is one of them.
    #[test]
    fn the_window_changes_the_hold_only_through_its_methods() {
        let window = include_str!("window.rs");
        let production = &window[..window.find("#[cfg(test)]").unwrap()];
        let body = |name: &str, next: &str| {
            let from = production.find(name).unwrap_or_else(|| panic!("{name}"));
            let rest = &production[from..];
            &rest[..rest.find(next).unwrap_or(rest.len())]
        };
        assert!(
            body("    fn peek_hide(", "    fn open_peek_overlay(").contains("self.hold.foot_gone(")
        );
        assert!(
            body("    fn foot_opened(", "    fn foot_closed(").contains("self.hold.foot_opened(")
        );
        assert!(
            body("    fn foot_closed(", "    /// A menu item asked for")
                .contains("self.hold.foot_gone(")
        );
        // No other place writes the flag by hand.
        assert_eq!(production.matches("self.hold.foot =").count(), 0);
    }

    // ---- P5 review S4 H1: the foot's keyboard reaches AppKit --------------------------------------

    #[test]
    fn a_popover_in_the_main_window_moves_the_first_responder_to_the_gpui_view() {
        for (peek_visible, panel_open) in [(false, false), (true, true), (false, true)] {
            assert_eq!(
                foot_keyboard(false, peek_visible, panel_open),
                FootKeyboard::GpuiView
            );
        }
    }

    #[test]
    fn a_popover_in_the_peeks_panel_makes_the_panel_key() {
        assert_eq!(foot_keyboard(true, true, true), FootKeyboard::PanelKey);
        // The panel went meanwhile: there is nothing to make key.
        assert_eq!(foot_keyboard(true, false, true), FootKeyboard::Nothing);
        assert_eq!(foot_keyboard(true, true, false), FootKeyboard::Nothing);
        assert_eq!(foot_keyboard(true, false, false), FootKeyboard::Nothing);
    }

    /// Source: the window does for the foot what it does for its other text entries: `focus_gpui`
    /// in the main window, `make_key` in the panel, and the foot's own code reaches them through
    /// the events it emits from every place a popover takes the keyboard (`take_keyboard` for a
    /// menu, `open_card` for a card) and gives the page the keyboard back where it ends.
    #[test]
    fn the_foot_reaches_focus_gpui_and_make_key_through_the_window() {
        let window = include_str!("window.rs");
        let handler = &window[window.find("fn foot_opened(").unwrap()..];
        let handler = &handler[..handler.find("fn foot_closed(").unwrap()];
        assert!(handler.contains("host.focus_gpui()"), "{handler}");
        assert!(handler.contains("overlay.make_key()"), "{handler}");
        assert!(handler.contains("self.hold.foot_opened("), "{handler}");
        let events = &window[window
            .find("BrowserEvent::FootOpened { panel } =>")
            .unwrap()..];
        assert!(events[..200].contains("this.foot_opened(*panel)"));
        // The foot: both ways of opening a popover announce the keyboard...
        let foot = include_str!("foot.rs");
        let take = &foot[foot.find("fn take_keyboard(").unwrap()..];
        let take = &take[..take.find("fn open_menu(").unwrap()];
        assert!(
            take.contains("self.announce_keyboard(window, cx)"),
            "{take}"
        );
        let announce = &foot[foot.find("fn announce_keyboard(").unwrap()..];
        let announce = &announce[..announce.find("/// Takes the keyboard").unwrap()];
        assert!(announce.contains("self.session.took("), "{announce}");
        assert!(announce.contains("self.say("), "{announce}");
        let open_menu = &foot[foot.find("fn open_menu(").unwrap()..];
        let open_menu = &open_menu[..open_menu.find("fn open_card(").unwrap()];
        assert!(
            open_menu.contains("self.take_keyboard(window, cx)"),
            "{open_menu}"
        );
        let open_card = &foot[foot.find("fn open_card(").unwrap()..];
        let open_card = &open_card[..open_card.find("pub fn open_kind(").unwrap()];
        assert!(
            open_card.contains("self.announce_keyboard(window, cx)"),
            "{open_card}"
        );
        // ...and the ways a popover ends hand the page the keyboard back: through the one function
        // that ends a popover (`Foot::end`, and `foot.rs`'s own tests hold every path to it).
        let finish = &foot[foot.find("fn finish(").unwrap()..];
        let finish = &finish[..finish.find("fn end_later(").unwrap()];
        assert!(finish.contains("self.end(Ended::Answered, cx)"), "{finish}");
        let outside = &foot[foot.find("fn pressed_outside(").unwrap()..];
        let outside = &outside[..outside.find("fn key_down(").unwrap()];
        assert!(outside.contains("self.end_later(window, cx)"), "{outside}");
    }

    // ---- the bar's card items ---------------------------------------------------------------------

    #[test]
    fn a_card_opens_in_the_foot_only_where_the_sidebar_is_drawn() {
        assert_eq!(card_route(true, true, false, false), CardRoute::Foot);
        // The tabs across the top: no foot, and the way back is the menu, not ⌘S.
        assert_eq!(
            card_route(false, false, false, false),
            CardRoute::Say(CardNeeds::TabsOnTop)
        );
        assert_eq!(
            card_route(false, true, false, false),
            CardRoute::Say(CardNeeds::TabsOnTop)
        );
        // Folded away: ⌘S shows it.
        assert_eq!(
            card_route(true, false, false, false),
            CardRoute::Say(CardNeeds::Folded)
        );
        // Squeezed out by a narrow window: ⌘S would do nothing useful, the window must widen.
        assert_eq!(
            card_route(true, false, true, false),
            CardRoute::Say(CardNeeds::Squeezed)
        );
        // Only peeking: it is on screen, so "show it" would be a lie; it goes with the pointer.
        assert_eq!(
            card_route(true, false, false, true),
            CardRoute::Say(CardNeeds::Peeking)
        );
    }

    /// P5 review L5: each case's sentence is true of that case. The top-tabs one names the menu
    /// item (⌘S does nothing there), the narrow-window one says to widen, the peeking one says the
    /// sidebar is out only for the moment; only the folded one says ⌘S shows it.
    #[test]
    fn the_notice_for_a_card_with_no_sidebar_says_the_true_thing() {
        let top_mac = CardNeeds::TabsOnTop.text_for(false);
        assert!(
            top_mac.contains("View > Move Tabs to the Sidebar"),
            "{top_mac}"
        );
        assert!(!top_mac.contains('\u{2318}'), "{top_mac}");
        let top_win = CardNeeds::TabsOnTop.text_for(true);
        assert!(
            top_win.contains("Move Tabs to the Sidebar")
                && top_win.contains("Emblem menu")
                && !top_win.contains("View >")
                && !top_win.contains('\u{2318}'),
            "{top_win}"
        );

        let folded_mac = CardNeeds::Folded.text_for(false);
        assert!(
            folded_mac.contains("\u{2318}S") && folded_mac.contains("Show it"),
            "{folded_mac}"
        );
        let folded_win = CardNeeds::Folded.text_for(true);
        assert!(
            folded_win.contains("Ctrl+S")
                && folded_win.contains("Show it")
                && !folded_win.contains('\u{2318}'),
            "{folded_win}"
        );

        let squeezed = CardNeeds::Squeezed.text();
        assert!(
            squeezed.contains("narrow") && squeezed.contains("wider"),
            "{squeezed}"
        );
        assert!(
            !squeezed.contains('\u{2318}') && !squeezed.contains("Ctrl+S"),
            "{squeezed}"
        );

        let peeking_mac = CardNeeds::Peeking.text_for(false);
        assert!(
            peeking_mac.contains("peeking")
                && peeking_mac.contains("\u{2318}S")
                && peeking_mac.contains("keep it open"),
            "{peeking_mac}"
        );
        let peeking_win = CardNeeds::Peeking.text_for(true);
        assert!(
            peeking_win.contains("peeking")
                && peeking_win.contains("Ctrl+S")
                && !peeking_win.contains('\u{2318}'),
            "{peeking_win}"
        );

        for case in [
            CardNeeds::TabsOnTop,
            CardNeeds::Folded,
            CardNeeds::Peeking,
            CardNeeds::Squeezed,
        ] {
            assert_eq!(case.text(), case.text_for(crate::ui::os_copy::IS_WINDOWS));
        }
        // The menu item exists under that name.
        // (P3e: in Top mode the item says where it moves the tabs: `tabs_position_words`.)
        assert!(include_str!("../menu.rs").contains("\"Move Tabs to the Sidebar\""));
    }
}
