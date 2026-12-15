//! The page slot: the part of the window the selected tab's page covers.
//!
//! The slot is a `div` with its own `FocusHandle` (GPUI focus on it means "a page has the
//! keyboard"; the window is never blurred, so the app's actions stay on the dispatch path, P0
//! finding 3). Inside it a `canvas` gets the slot's bounds on every frame, and its prepaint
//! reconciles the native page views with the state (`place_pages`):
//! - the selected tab's view is placed over the slot (`HostView::place`; nothing changes when
//!   nothing moved);
//! - every other placed view is hidden;
//! - a placed surface no tab holds any more (closed, slept, crashed) is removed
//!   (`HostView::prune`). Paint alone is not enough for that: GPUI does not paint a hidden or
//!   minimized window, so the window also prunes from its observer of the browser
//!   (`prune_pages`, on every engine notify), and `HostView` holds each page view weakly, so a
//!   view the web engine dropped is gone at once even before it is pruned (I1);
//! - if a page that had the keyboard was hidden or removed, the keyboard goes to the selected
//!   page (or to GPUI when there is none).
//!
//! **Corners.** The page can be the bottom of a rounded card (P3c, P6). The toolbar is the card's
//! top and the page starts under it, so only the page's bottom corners are rounded: `Radii::gpui`
//! rounds the slot's own background there (so an internal page's ground has round corners) and
//! `Radii::native` is the radius `HostView` clips every web view's bottom corners to
//! (`set_round_top(false)`); `place_pages` sets it before placing anything, from the same prepaint,
//! so a web view never shows square for a frame.
//!
//! **Internal pages.** When the selected tab is an internal page (`Life::Internal`,
//! `emblem://…`), the slot draws its GPUI view (`pages::selected_page`) and hosts no web view:
//! the tab has no surface, so the reconcile above hides every page view, and a web view that had
//! the keyboard gives it to GPUI.
//!
//! **The new-tab page (P6).** A blank tab (no address, not opened by a page) shows the new-tab page,
//! and a web view of its own, if it has one, would cover it (the engine makes none until the tab's
//! first navigation, P6 F3): the reconcile places the surface `newtab::placed_surface` names (none
//! for a blank tab), and the slot's last child, `newtab::NewTabSlot`, draws the page for it. A
//! pop-up with no address yet holds a live document of its own and is not a blank tab: its view is
//! placed and the page is not drawn (`newtab::shows`).
//!
//! **Split view (#28).** While a pair is on screen (`split_view::shown`) the same one reconcile
//! places both pages, each in its pane (`split_view::placements`), and hides the rest: two
//! canvases would each hide the other's page. The slot draws what GPUI owns of a split, all of it
//! in room no page covers: the 8 pt divider gap between the panes (drag it; one `split.resize` on
//! release, a double-click evens it), the 2 pt focus marker band above each pane, the strip
//! "This page is asking something. Click to answer." over the top of an unfocused page that waits
//! on a dialog, and an unfocused blank pane's "Empty page. Click to type an address."; the new-tab
//! page only ever in the focused pane. With the flag off, or no pair, the slot is as it was.

use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::rc::Rc;

use crate::platform::sys::{HostView, trampoline};
use emblem_domain::Strip;
use emblem_primitives::SurfaceId;
use gpui::{
    AnyElement, App, Bounds, CursorStyle, Entity, FocusHandle, Hsla, KeyDownEvent, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Window, canvas, div, prelude::*, px,
};

use crate::app::{Browser, with_browser};
use crate::ui::layout::Rect;
use crate::ui::pages::{newtab, settings};
use crate::ui::split_view::{self, Content, Divider, Side};

/// The window's `HostView`, shared by the window and the slot's canvas.
pub type SharedHost = Rc<RefCell<Option<HostView>>>;

/// The radii of the page's bottom corners, in points (its top corners are square: the toolbar or
/// the tab strip is above it). They are two numbers because the two halves of the page are rounded
/// by different hands: GPUI draws the slot's ground and the internal pages, and AppKit clips a web
/// view (`HostView::set_corner_radius`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Radii {
    /// The slot's own background, at its bottom corners.
    pub gpui: f32,
    /// What a web view is clipped to, at its bottom corners.
    pub native: f32,
}

/// The divider of a split, kept by the window across frames: the drag going on (view state: the
/// panes follow it live, and the state hears one `split.resize` on release) and the slot's width
/// as the last frame measured it (what a drag shares out).
#[derive(Clone, Default)]
pub struct DividerHold {
    pub drag: Rc<RefCell<Divider>>,
    width: Rc<Cell<f32>>,
    height: Rc<Cell<f32>>,
}

impl DividerHold {
    /// The split a drag shows now, while one is going.
    pub fn live(&self) -> Option<u16> {
        self.drag.try_borrow().ok().and_then(|d| d.live())
    }
}

/// The colours of what the slot draws of a split.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SplitLook {
    /// The focus marker's line.
    pub marker: Hsla,
    /// The words of the asking strip and of an empty pane.
    pub ink_dim: Hsla,
    /// The divider's grip and the asking strip's ground.
    pub grip: Hsla,
}

/// What the slot draws of a split this frame, read from the state by the window
/// (`SplitSlot::of`). `shown` is `None` with no pair on screen (or the flag off): one page.
#[derive(Clone)]
pub struct SplitSlot {
    shown: Option<split_view::Shown>,
    contents: [Content; 2],
    /// The unfocused page waits on a dialog.
    asking: bool,
    divider: DividerHold,
    drafts: newtab::DraftHold,
    look: SplitLook,
}

impl SplitSlot {
    pub fn of(
        state: &emblem_domain::BrowserState,
        divider: &DividerHold,
        drafts: &newtab::DraftHold,
        look: SplitLook,
    ) -> Self {
        let strip = &state.strip;
        let shown = split_view::shown(strip, state.settings.flags.split_view);
        let contents = shown.map_or([Content::Page; 2], |s| split_view::contents(strip, s));
        let asking = shown
            .and_then(|s| strip.get(s.partner_tab()))
            .is_some_and(split_view::asking);
        SplitSlot {
            shown,
            contents,
            asking,
            divider: divider.clone(),
            drafts: drafts.clone(),
            look,
        }
    }
}

/// The slot element. `page` is the internal page to draw (`pages::slot_page`), `None` when
/// the selected tab is a web page (or there is none).
pub fn page_slot(
    browser: &Entity<Browser>,
    host: &SharedHost,
    focus: &FocusHandle,
    background: Hsla,
    radii: Radii,
    page: Option<gpui::AnyElement>,
    split: SplitSlot,
) -> impl IntoElement {
    let newtab = newtab::NewTabSlot::new(browser, host, focus, &split.drafts);
    let measured_w = split.divider.width.clone();
    let measured_h = split.divider.height.clone();
    let place_hold = split.divider.clone();
    let browser = browser.clone();
    let host = host.clone();
    let keys = focus.clone();
    let slot = slot_sizing(div())
        .id("page-slot")
        .track_focus(focus)
        // Tab from the page itself (the slot has the keyboard, no control of the page has) goes to
        // the page's first tab stop, Shift-Tab to its last (Settings' switches and buttons). A
        // control's own Tab is its page's. Nothing for a web page: AppKit gives it its keys.
        .on_key_down(move |e: &KeyDownEvent, window, cx| {
            trampoline::guard(|| {
                if !keys.is_focused(window) {
                    return;
                }
                match settings::key_act_of(e) {
                    settings::KeyAct::Next => {
                        cx.stop_propagation();
                        window.focus_next(cx);
                    }
                    settings::KeyAct::Back => {
                        cx.stop_propagation();
                        window.focus_prev(cx);
                    }
                    _ => {}
                }
            });
        })
        .relative()
        .rounded_bl(px(radii.gpui))
        .rounded_br(px(radii.gpui))
        .bg(background)
        .child(crate::ui::offer_list::anchor(&browser, &host))
        // P4 (V-M5): the save prompt covers the slot's top; it never takes room from the page.
        .child(crate::ui::save_prompt::anchor(&browser, &host))
        .child({
            // It only measures the slot and reconciles the web views; it draws nothing.
            let (browser, host) = (browser.clone(), host.clone());
            canvas(
                move |bounds, _, cx| {
                    trampoline::guard(|| {
                        measured_w.set(f32::from(bounds.size.width));
                        measured_h.set(f32::from(bounds.size.height));
                        place_pages(&browser, &host, bounds, radii.native, place_hold.live(), cx);
                    });
                },
                |_, (), _, _| {},
            )
            .absolute()
            .top_0()
            .left_0()
            .size_full()
        });
    match split.shown {
        None => slot
            .children(page)
            // P6-D: the new-tab page, for a blank tab (nothing for any other).
            .child(newtab)
            .into_any_element(),
        Some(shown) => slot
            .child(split_panes(&browser, shown, &split, radii, page, newtab))
            .children(drag_layer(&browser, shown.pair.axis, &split.divider))
            .into_any_element(),
    }
}

/// The two panes of the pair on screen, the divider's gap between them and a marker band above
/// each, laid out by flex so that they are exactly `split_view::panes` of the slot's bounds (the
/// left pane grows by `permille`, the right one by the rest, from no basis; the gap is fixed).
fn split_panes(
    browser: &Entity<Browser>,
    shown: split_view::Shown,
    split: &SplitSlot,
    radii: Radii,
    page: Option<AnyElement>,
    newtab: newtab::NewTabSlot,
) -> AnyElement {
    let permille = split
        .divider
        .live()
        .unwrap_or(shown.pair.permille)
        .clamp(emblem_domain::tabs::PAIR_MIN, emblem_domain::tabs::PAIR_MAX);
    let mut focused_body: Vec<AnyElement> = page.into_iter().collect();
    focused_body.push(newtab.into_any_element());
    let mut focused_body = Some(focused_body);
    let axis = shown.pair.axis;
    let rows = axis == emblem_domain::tabs::SplitAxis::Rows;
    let mut pane = |side: Side| {
        let index = usize::from(side == Side::Right);
        let content = split.contents.get(index).copied().unwrap_or(Content::Page);
        let focused = side == shown.focused;
        let body = div()
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.))
            .w_full()
            .rounded_bl(px(radii.gpui))
            .rounded_br(px(radii.gpui));
        let body = if focused {
            body.children(focused_body.take().unwrap_or_default())
        } else {
            body.when(split.asking, |d| {
                d.child(asking_strip(browser, side, split.look))
            })
            .when(content == Content::Empty, |d| {
                d.child(empty_pane(browser, side, split.look))
            })
        };
        let grow = if side == Side::Left {
            f32::from(permille)
        } else {
            f32::from(1000 - permille)
        };
        let mut column = div()
            .id(("split-pane", index))
            .flex()
            .flex_col()
            .flex_basis(px(0.))
            .when(!rows, |d| d.min_w(px(0.)).h_full())
            .when(rows, |d| d.min_h(px(0.)).w_full())
            .child(
                div()
                    .flex_none()
                    .w_full()
                    .h(px(split_view::MARKER_H))
                    .when(focused, |d| d.bg(split.look.marker)),
            )
            .child(body);
        column.style().flex_grow = Some(grow);
        column.style().flex_shrink = Some(1.);
        column
    };
    let left = pane(Side::Left);
    let right = pane(Side::Right);
    div()
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .flex()
        .when(!rows, |d| d.flex_row())
        .when(rows, |d| d.flex_col())
        .child(left)
        .child(divider(browser, permille, axis, &split.divider, split.look))
        .child(right)
        .into_any_element()
}

/// Runs `split.*` from the slot, through `Browser::ui` (what the person should hear of a refusal
/// goes to the notice bar).
fn run(browser: &Entity<Browser>, (id, params): (&'static str, serde_json::Value), cx: &mut App) {
    with_browser(browser, cx, |b, cx| {
        b.ui(id, params, cx);
    });
}

/// The divider: the gap between the panes, with a grip in its middle. A press starts a drag (the
/// panes follow it live; `drag_layer` hears the moves), a double-click evens the split.
fn divider(
    browser: &Entity<Browser>,
    permille: u16,
    axis: emblem_domain::tabs::SplitAxis,
    hold: &DividerHold,
    look: SplitLook,
) -> AnyElement {
    let rows = axis == emblem_domain::tabs::SplitAxis::Rows;
    let (browser, hold) = (browser.clone(), hold.clone());
    div()
        .id("split-divider")
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .when(!rows, |d| {
            d.w(px(split_view::GAP))
                .h_full()
                .cursor(CursorStyle::ResizeLeftRight)
        })
        .when(rows, |d| {
            d.h(px(split_view::GAP))
                .w_full()
                .cursor(CursorStyle::ResizeUpDown)
        })
        .on_mouse_down(
            MouseButton::Left,
            move |e: &MouseDownEvent, window: &mut Window, cx: &mut App| {
                trampoline::guard(|| {
                    cx.stop_propagation();
                    let (pos, room) = if rows {
                        (f32::from(e.position.y), hold.height.get())
                    } else {
                        (f32::from(e.position.x), hold.width.get())
                    };
                    let asked = hold
                        .drag
                        .try_borrow_mut()
                        .ok()
                        .and_then(|mut d| d.press(e.click_count, pos, permille, room));
                    if let Some(permille) = asked {
                        run(&browser, split_view::resize_command(permille), cx);
                    }
                    window.refresh();
                });
            },
        )
        .child(if rows {
            div().w(px(32.)).h(px(2.)).rounded(px(1.)).bg(look.grip)
        } else {
            div().w(px(2.)).h(px(32.)).rounded(px(1.)).bg(look.grip)
        })
        .into_any_element()
}

/// While the divider is held: a transparent layer over the slot that takes the moves and the
/// release. The press began on GPUI's own view, so AppKit sends it the drag even over a page.
fn drag_layer(
    browser: &Entity<Browser>,
    axis: emblem_domain::tabs::SplitAxis,
    hold: &DividerHold,
) -> Option<AnyElement> {
    let dragging = hold.drag.try_borrow().is_ok_and(|d| d.is_dragging());
    if !dragging {
        return None;
    }
    let rows = axis == emblem_domain::tabs::SplitAxis::Rows;
    let (moved, up, up_out) = (hold.clone(), hold.clone(), hold.clone());
    let (b_moved, b_up, b_out) = (browser.clone(), browser.clone(), browser.clone());
    Some(
        div()
            .id("split-drag")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .cursor(if rows {
                CursorStyle::ResizeUpDown
            } else {
                CursorStyle::ResizeLeftRight
            })
            .on_mouse_move(move |e: &MouseMoveEvent, window, cx| {
                trampoline::guard(|| {
                    let down = e.pressed_button == Some(MouseButton::Left);
                    let pos = if rows {
                        f32::from(e.position.y)
                    } else {
                        f32::from(e.position.x)
                    };
                    let out = moved
                        .drag
                        .try_borrow_mut()
                        .ok()
                        .map(|mut d| d.moved(pos, down));
                    if let Some((redraw, set)) = out {
                        if let Some(permille) = set {
                            run(&b_moved, split_view::resize_command(permille), cx);
                        }
                        if redraw {
                            window.refresh();
                        }
                    }
                });
            })
            .on_mouse_up(MouseButton::Left, move |_: &MouseUpEvent, window, cx| {
                trampoline::guard(|| released(&b_up, &up, window, cx));
            })
            .on_mouse_up_out(MouseButton::Left, move |_: &MouseUpEvent, window, cx| {
                trampoline::guard(|| released(&b_out, &up_out, window, cx));
            })
            .into_any_element(),
    )
}

/// The divider's button went up: the drag's one `split.resize`.
fn released(browser: &Entity<Browser>, hold: &DividerHold, window: &mut Window, cx: &mut App) {
    let set = hold
        .drag
        .try_borrow_mut()
        .ok()
        .and_then(|mut d| d.release());
    if let Some(permille) = set {
        run(browser, split_view::resize_command(permille), cx);
    }
    window.refresh();
}

/// The strip over an unfocused page that waits on a dialog: it takes the pane's top
/// `ASKING_H` (the page is placed under it), and a click focuses that page, whose dialog the
/// banner then shows.
fn asking_strip(browser: &Entity<Browser>, side: Side, look: SplitLook) -> AnyElement {
    let browser = browser.clone();
    div()
        .id(("split-asking", usize::from(side == Side::Right)))
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .w_full()
        .h(px(split_view::ASKING_H))
        .bg(look.grip.opacity(0.25))
        .text_size(px(12.))
        .text_color(look.ink_dim)
        .cursor(CursorStyle::PointingHand)
        .overflow_hidden()
        .whitespace_nowrap()
        .on_mouse_down(MouseButton::Left, move |_: &MouseDownEvent, _, cx| {
            trampoline::guard(|| run(&browser, split_view::focus_command(side), cx));
        })
        .child(split_view::ASKING_TEXT)
        .into_any_element()
}

/// An unfocused blank pane: the card's ground (the slot's) and one line; a click focuses it, and
/// the new-tab page comes up there with its box.
fn empty_pane(browser: &Entity<Browser>, side: Side, look: SplitLook) -> AnyElement {
    let browser = browser.clone();
    div()
        .id(("split-empty", usize::from(side == Side::Right)))
        .flex()
        .flex_1()
        .min_h(px(0.))
        .w_full()
        .items_center()
        .justify_center()
        .px(px(12.))
        .text_size(px(13.))
        .text_color(look.ink_dim)
        .cursor(CursorStyle::PointingHand)
        .on_mouse_down(MouseButton::Left, move |_: &MouseDownEvent, _, cx| {
            trampoline::guard(|| run(&browser, split_view::focus_command(side), cx));
        })
        .child(split_view::EMPTY_TEXT)
        .into_any_element()
}

/// How the slot takes its room in the column it ends (the card under the toolbar, the notice and
/// the bookmarks bar; or the window under the strip): what is left (`flex_1`), and never more.
///
/// `min_h(0)` is the fix of QA 0.1.0 (settings 3: with the bookmarks bar on, the end of Settings
/// could not be scrolled to). A flex item's automatic minimum height (CSS `min-height: auto`, which
/// GPUI's Taffy follows) is its content's height capped at its own height, and the slot's own height
/// is the whole column's (`size_full`). So an internal page taller than the card (Settings) kept the
/// slot at the card's full height, and everything above it in the card (the toolbar, 33 points, and
/// the bookmarks bar, 28) pushed its bottom out of the card, which clips: the page's last 61 points
/// were never on screen. The page's own bottom padding hid the toolbar's 33; the bar's 28 cut text.
/// With no minimum the slot is the card's height less what is above it, and the page scrolls to its
/// end. A web page was not hit (the slot holds no content of its own then).
pub fn slot_sizing<E: Styled>(element: E) -> E {
    element.flex_1().size_full().min_h(px(0.))
}

/// What `prune_and_refocus` needs of the window's pages (`HostView`; a fake in the tests).
pub trait Pages {
    fn prune(&mut self, live: &BTreeSet<SurfaceId>);
    fn page_has_focus(&self) -> Option<SurfaceId>;
    fn focus_page(&self, surface: SurfaceId) -> bool;
    fn focus_gpui(&self) -> bool;
}

/// What the slot's reconcile needs besides: placing a page at a rect (false when the web engine
/// has no view for it), hiding one, and which are placed.
pub trait Placing: Pages {
    fn place(&mut self, surface: SurfaceId, rect: Rect) -> bool;
    fn hide(&mut self, surface: SurfaceId);
    fn surfaces(&self) -> Vec<SurfaceId>;
}

impl Pages for HostView {
    fn prune(&mut self, live: &BTreeSet<SurfaceId>) {
        HostView::prune(self, live);
    }
    fn page_has_focus(&self) -> Option<SurfaceId> {
        HostView::page_has_focus(self)
    }
    fn focus_page(&self, surface: SurfaceId) -> bool {
        HostView::focus_page(self, surface)
    }
    fn focus_gpui(&self) -> bool {
        HostView::focus_gpui(self)
    }
}

/// The window's `HostView` with the web engine's views: `place_with` places a surface's view at
/// bounds when the engine has one (the view's type is each OS's, so it is the caller's closure).
struct LivePages<'a, F: FnMut(&mut HostView, SurfaceId, Bounds<Pixels>) -> bool> {
    host: &'a mut HostView,
    place_with: F,
}

impl<F: FnMut(&mut HostView, SurfaceId, Bounds<Pixels>) -> bool> Pages for LivePages<'_, F> {
    fn prune(&mut self, live: &BTreeSet<SurfaceId>) {
        self.host.prune(live);
    }
    fn page_has_focus(&self) -> Option<SurfaceId> {
        self.host.page_has_focus()
    }
    fn focus_page(&self, surface: SurfaceId) -> bool {
        self.host.focus_page(surface)
    }
    fn focus_gpui(&self) -> bool {
        self.host.focus_gpui()
    }
}

impl<F: FnMut(&mut HostView, SurfaceId, Bounds<Pixels>) -> bool> Placing for LivePages<'_, F> {
    fn place(&mut self, surface: SurfaceId, rect: Rect) -> bool {
        (self.place_with)(self.host, surface, bounds_of(rect))
    }
    fn hide(&mut self, surface: SurfaceId) {
        self.host.hide(surface);
    }
    fn surfaces(&self) -> Vec<SurfaceId> {
        self.host.surfaces()
    }
}

/// GPUI bounds as a layout rect, and back.
pub fn rect_of(b: Bounds<Pixels>) -> Rect {
    Rect {
        x: f32::from(b.origin.x),
        y: f32::from(b.origin.y),
        w: f32::from(b.size.width),
        h: f32::from(b.size.height),
    }
}

fn bounds_of(r: Rect) -> Bounds<Pixels> {
    Bounds::new(gpui::point(px(r.x), px(r.y)), gpui::size(px(r.w), px(r.h)))
}

/// The surfaces that may stay in the window: a tab holds them and the web engine still has
/// their view (`has_view`).
pub fn live_surfaces(strip: &Strip, has_view: impl Fn(SurfaceId) -> bool) -> BTreeSet<SurfaceId> {
    strip
        .tabs
        .iter()
        .filter_map(|t| t.surface)
        .filter(|s| has_view(*s))
        .collect()
}

/// Drops every page not in `live`. If the page that had the keyboard went, the keyboard goes
/// to `selected` (or to GPUI when it cannot take it).
pub fn prune_and_refocus(
    pages: &mut impl Pages,
    live: &BTreeSet<SurfaceId>,
    selected: Option<SurfaceId>,
) {
    let had_keyboard = pages.page_has_focus();
    pages.prune(live);
    if let Some(lost) = had_keyboard
        && !live.contains(&lost)
    {
        let moved = selected.is_some_and(|s| pages.focus_page(s));
        if !moved {
            pages.focus_gpui();
        }
    }
}

/// The one reconcile of the slot (see the module docs): prune what is not `live`, place each of
/// `wanted` (one page, or a pair's two, the focused first), hide every other placed page, and if
/// the page that had the keyboard is no longer on screen, give it to `keyboard_to` (the focused
/// page; GPUI when it has none or cannot take it). A page on screen that has the keyboard keeps
/// it: a click in the partner's page made it first responder, and its `split.focus` follows.
pub fn reconcile(
    pages: &mut impl Placing,
    live: &BTreeSet<SurfaceId>,
    wanted: &[(SurfaceId, Rect)],
    keyboard_to: Option<SurfaceId>,
) {
    let had_keyboard = pages.page_has_focus();
    pages.prune(live);
    for (surface, rect) in wanted {
        pages.place(*surface, *rect);
    }
    let on_screen = |s: SurfaceId| wanted.iter().any(|(w, _)| *w == s);
    for surface in pages.surfaces() {
        if !on_screen(surface) {
            pages.hide(surface);
        }
    }
    if let Some(lost) = had_keyboard
        && !on_screen(lost)
    {
        let moved = keyboard_to.is_some_and(|s| pages.focus_page(s));
        if !moved {
            pages.focus_gpui();
        }
    }
}

/// I1: runs from the window's observer of the browser (every engine notify: a command, a web
/// event, a timer, the memory pressure, the tick), outside paint, so a page the engine slept,
/// closed or lost leaves the window even when GPUI paints nothing (a hidden or minimized
/// window). The prepaint (`place_pages`) still does the same on every frame.
pub fn prune_pages(browser: &Entity<Browser>, host: &SharedHost, cx: &App) {
    let Ok(mut host) = host.try_borrow_mut() else {
        return;
    };
    let Some(host) = host.as_mut() else {
        return;
    };
    let b = browser.read(cx);
    let strip = &b.state().strip;
    let live = live_surfaces(strip, |s| b.wk().native_view(s).is_some());
    let selected = newtab::placed_surface(strip);
    prune_and_refocus(host, &live, selected);
}

/// See the module docs. `live_split` is the split a divider drag shows, while one is going.
fn place_pages(
    browser: &Entity<Browser>,
    host: &SharedHost,
    bounds: Bounds<Pixels>,
    native_radius: f32,
    live_split: Option<u16>,
    cx: &App,
) {
    let Ok(mut host) = host.try_borrow_mut() else {
        return;
    };
    let Some(host) = host.as_mut() else {
        return;
    };
    // Before any `place`: a container made now has the radius from its first frame, and a changed
    // radius (full screen, a fold) reaches the pages already placed. No change, no work.
    host.set_corner_radius(f64::from(native_radius));
    // The toolbar (or the strip) is above the page: only its bottom corners are rounded.
    host.set_round_top(false);
    let b = browser.read(cx);
    let state = b.state();
    let strip = &state.strip;
    let wanted = split_view::placements(
        strip,
        state.settings.flags.split_view,
        rect_of(bounds),
        live_split,
    );
    let live = live_surfaces(strip, |s| b.wk().native_view(s).is_some());
    let mut pages = LivePages {
        host,
        place_with: |host: &mut HostView, surface, bounds| match b.wk().native_view(surface) {
            Some(view) => {
                host.place(surface, view, bounds);
                true
            }
            None => false,
        },
    };
    reconcile(&mut pages, &live, &wanted, newtab::placed_surface(strip));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// QA 0.1.0 (settings 3): the slot may shrink below its content: its minimum height is 0, so
    /// it is the room the toolbar and the bars leave, and a page taller than that scrolls to its end
    /// instead of being cut by the card. It still takes all of that room.
    #[test]
    fn the_slot_has_no_minimum_height_and_takes_the_room_left() {
        let mut slot = slot_sizing(div());
        let style = slot.style();
        assert_eq!(style.min_size.height, Some(px(0.).into()));
        assert_eq!(style.flex_grow, Some(1.));
        assert_eq!(style.flex_shrink, Some(1.));
        assert_eq!(style.size.width, Some(gpui::relative(1.).into()));
    }
    use std::cell::{Cell, RefCell};

    use emblem_domain::Tab;
    use emblem_primitives::{Millis, TabId};

    /// Placed pages, the one with the keyboard, and where the keyboard was sent.
    #[derive(Default)]
    struct FakePages {
        placed: BTreeSet<SurfaceId>,
        focus: Cell<Option<SurfaceId>>,
        gpui_focused: Cell<bool>,
        pruned: RefCell<Vec<BTreeSet<SurfaceId>>>,
        /// The surfaces the web engine has a view for (what `place` can place).
        views: BTreeSet<SurfaceId>,
        hidden: RefCell<BTreeSet<SurfaceId>>,
        rects: RefCell<std::collections::BTreeMap<SurfaceId, Rect>>,
    }

    impl Pages for FakePages {
        fn prune(&mut self, live: &BTreeSet<SurfaceId>) {
            self.pruned.borrow_mut().push(live.clone());
            self.placed.retain(|s| live.contains(s));
            if self.focus.get().is_some_and(|f| !live.contains(&f)) {
                self.focus.set(None);
            }
        }
        fn page_has_focus(&self) -> Option<SurfaceId> {
            self.focus.get()
        }
        fn focus_page(&self, surface: SurfaceId) -> bool {
            let ok = self.placed.contains(&surface);
            if ok {
                self.focus.set(Some(surface));
            }
            ok
        }
        fn focus_gpui(&self) -> bool {
            self.gpui_focused.set(true);
            true
        }
    }

    /// The fake as the reconcile sees it: placing needs a view (`views`), and records where.
    impl Placing for FakePages {
        fn place(&mut self, surface: SurfaceId, rect: Rect) -> bool {
            if !self.views.contains(&surface) {
                return false;
            }
            self.placed.insert(surface);
            self.hidden.borrow_mut().remove(&surface);
            self.rects.borrow_mut().insert(surface, rect);
            true
        }
        fn hide(&mut self, surface: SurfaceId) {
            self.hidden.borrow_mut().insert(surface);
        }
        fn surfaces(&self) -> Vec<SurfaceId> {
            self.placed.iter().copied().collect()
        }
    }

    impl FakePages {
        /// The placed pages that are not hidden.
        fn visible(&self) -> BTreeSet<SurfaceId> {
            let hidden = self.hidden.borrow();
            self.placed
                .iter()
                .filter(|s| !hidden.contains(s))
                .copied()
                .collect()
        }
    }

    fn placed(surfaces: &[u64], focus: Option<u64>) -> FakePages {
        FakePages {
            placed: surfaces.iter().map(|s| SurfaceId(*s)).collect(),
            focus: Cell::new(focus.map(SurfaceId)),
            ..FakePages::default()
        }
    }

    /// I1: with no live surface (every tab slept or closed) the page is dropped, outside paint,
    /// and the keyboard it had goes back to GPUI.
    #[test]
    fn prune_with_nothing_live_drops_the_page() {
        let mut pages = placed(&[1], Some(1));
        prune_and_refocus(&mut pages, &BTreeSet::new(), None);
        assert_eq!(pages.pruned.borrow().as_slice(), [BTreeSet::new()]);
        assert!(pages.placed.is_empty());
        assert!(pages.gpui_focused.get());
    }

    #[test]
    fn prune_keeps_the_live_pages_and_moves_a_lost_keyboard_to_the_selected_one() {
        let mut pages = placed(&[1, 2], Some(2));
        let live = BTreeSet::from([SurfaceId(1)]);
        prune_and_refocus(&mut pages, &live, Some(SurfaceId(1)));
        assert_eq!(pages.placed, live);
        assert_eq!(pages.focus.get(), Some(SurfaceId(1)));
        assert!(!pages.gpui_focused.get());
        // The keyboard on a page that stays is left alone.
        let mut pages = placed(&[1, 2], Some(2));
        prune_and_refocus(
            &mut pages,
            &BTreeSet::from([SurfaceId(2)]),
            Some(SurfaceId(1)),
        );
        assert_eq!(pages.focus.get(), Some(SurfaceId(2)));
        assert!(!pages.gpui_focused.get());
    }

    #[test]
    fn live_surfaces_are_the_tabs_views_the_web_engine_still_has() {
        let mut strip = Strip::default();
        for (id, surface) in [(1, Some(10)), (2, None), (3, Some(30))] {
            let mut tab = Tab::new(TabId(id), Millis(0));
            tab.surface = surface.map(SurfaceId);
            strip.tabs.push(tab);
        }
        let live = live_surfaces(&strip, |s| s != SurfaceId(30));
        assert_eq!(live, BTreeSet::from([SurfaceId(10)]));
        assert!(live_surfaces(&Strip::default(), |_| true).is_empty());
    }

    // ---- split view (#28): the one reconcile ------------------------------------------------

    use emblem_domain::Life;
    use emblem_domain::tabs::TabPair;
    use emblem_primitives::SiteUrl;

    /// Tabs 1..=4, web pages with views (surface = 10 × id), 2 and 3 paired, `selected` selected.
    fn paired(selected: u64) -> Strip {
        let tabs = (1..=4)
            .map(|id| {
                let mut t = Tab::new(TabId(id), Millis(id));
                t.life = Life::Active;
                t.url = SiteUrl::parse(&format!("https://site{id}.example/")).ok();
                t.surface = Some(SurfaceId(10 * id));
                t
            })
            .collect();
        Strip {
            tabs,
            selected: Some(TabId(selected)),
            splits: vec![TabPair::new(TabId(2), TabId(3), 400)],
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

    /// The fake with every tab's view placed once (as after a few tab switches), the keyboard on
    /// `focus`.
    fn all_placed(focus: Option<u64>) -> FakePages {
        let mut pages = placed(&[10, 20, 30, 40], focus);
        pages.views = pages.placed.clone();
        pages
    }

    /// One frame of the slot's reconcile for `strip`, as `place_pages` runs it.
    fn frame(pages: &mut FakePages, strip: &Strip, split_on: bool) {
        let wanted = split_view::placements(strip, split_on, area(), None);
        let live = live_surfaces(strip, |s| pages.views.contains(&s));
        reconcile(pages, &live, &wanted, newtab::placed_surface(strip));
    }

    #[test]
    fn the_reconcile_places_both_pages_of_the_pair_and_hides_the_rest() {
        let strip = paired(3);
        let mut pages = all_placed(Some(30));
        frame(&mut pages, &strip, true);
        assert_eq!(
            pages.visible(),
            BTreeSet::from([SurfaceId(20), SurfaceId(30)])
        );
        let cut = split_view::panes(
            area(),
            400,
            emblem_domain::tabs::SplitAxis::Columns,
            Side::Right,
        );
        assert_eq!(pages.rects.borrow()[&SurfaceId(20)], cut.left);
        assert_eq!(pages.rects.borrow()[&SurfaceId(30)], cut.right);
        // Nothing is pruned that a tab still holds; the keyboard stays where it was.
        assert_eq!(pages.placed.len(), 4);
        assert_eq!(pages.focus.get(), Some(SurfaceId(30)));
        assert!(!pages.gpui_focused.get());
    }

    /// Focus moving from one pane to the other never hides the partner, frame after frame.
    #[test]
    fn the_partner_is_never_hidden_while_the_pair_is_on_screen() {
        let mut pages = all_placed(Some(30));
        for selected in [3, 2, 3, 2] {
            frame(&mut pages, &paired(selected), true);
            assert!(pages.visible().contains(&SurfaceId(20)), "{selected}");
            assert!(pages.visible().contains(&SurfaceId(30)), "{selected}");
            assert!(!pages.hidden.borrow().contains(&SurfaceId(20)));
            assert!(!pages.hidden.borrow().contains(&SurfaceId(30)));
        }
        // Leaving the pair hides both of its pages.
        frame(&mut pages, &paired(4), true);
        assert_eq!(pages.visible(), BTreeSet::from([SurfaceId(40)]));
    }

    #[test]
    fn with_the_flag_off_only_the_selected_page_is_placed_over_the_whole_slot() {
        let mut pages = all_placed(None);
        frame(&mut pages, &paired(3), false);
        assert_eq!(pages.visible(), BTreeSet::from([SurfaceId(30)]));
        assert_eq!(pages.rects.borrow()[&SurfaceId(30)], area());
    }

    /// A keyboard on a page that is hidden goes to the focused page; one on the partner (a click
    /// made it first responder, its `split.focus` follows) is left alone.
    #[test]
    fn a_keyboard_lost_from_a_hidden_page_goes_to_the_focused_one() {
        let mut pages = all_placed(Some(40));
        frame(&mut pages, &paired(2), true);
        assert_eq!(pages.focus.get(), Some(SurfaceId(20)));
        let mut pages = all_placed(Some(30));
        frame(&mut pages, &paired(2), true);
        assert_eq!(pages.focus.get(), Some(SurfaceId(30)));
        assert!(!pages.gpui_focused.get());
        // The focused page is a blank tab (the new-tab page): GPUI takes it.
        let mut strip = paired(2);
        strip.tabs[1] = Tab::new(TabId(2), Millis(0));
        let mut pages = all_placed(Some(40));
        frame(&mut pages, &strip, true);
        assert!(pages.gpui_focused.get());
        assert_eq!(pages.visible(), BTreeSet::from([SurfaceId(30)]));
    }
}
