//! The bottom bar of the sidebar (P6, decision 6; it replaces the P5 foot): one row under the tab
//! list, `[downloads button] [one dot per space] [chevron]`, as in Dia and Zen. The module keeps its
//! name and `FOOT_H` (the sidebar's seam); the P5 foot's row of emoji buttons, its profile badge and
//! its `+` are gone (the emoji stays as the space's icon in menus, the profile is in the chevron's
//! menu and on the new-tab page's chip).
//!
//! - **The downloads button** (`Icon::Download`) runs what the Show Downloads menu item runs:
//!   `page.open {"page":"downloads"}`.
//! - **The dots**: one per space, all 6 pt and 12 pt apart, the current one bright, the others dim.
//!   A click enters the space (`space.enter`); a right click opens the space menu about that space
//!   (`space_menu`). More dots than fit (at most 9, fewer in a narrow sidebar): the first and the
//!   last stay, the window of dots around the current space shows, and a "…" stands for each gap
//!   and opens the menu. The current space is always a dot.
//! - **The chevron** (`Icon::ChevronDown`) opens the space menu about the current space.
//! - With the `spaces` flag off (R6) the bar is the downloads button alone.
//!
//! The menus and cards are a `Popover` (`popover`) drawn inside the bar's own element tree, above the
//! row: part of the sidebar, so it works in the peek's panel too, and no native overlay is needed.
//! It closes on an outside click (`on_mouse_down_out`), on Esc, and when the keyboard leaves it (a
//! click on a page takes it: `on_focus_out`). The one exception to "inside the sidebar" is the menu
//! the new-tab page's chip opens (`open_profile_menu`): it is drawn at the chip (a deferred,
//! anchored element), because the chip is not in the sidebar.
//!
//! - **The keyboard** (P5 review H1): GPUI focus is the popover's own, but a GPUI entry in front
//!   of a page also needs AppKit's first responder moved, and the bar cannot do that (the window
//!   owns the native view). So a popover that opens says so (`BrowserEvent::FootOpened`) and the
//!   window does what it does for its other text entries: `HostView::focus_gpui` in the main
//!   window, `Overlay::make_key` in the peek's panel (which also holds the peek out while the
//!   popover is open: `FootClosed` lets it go).
//!
//! - **The hand-off** (P5 review M1, L2, L7): every way a popover can end goes through one function
//!   (`Foot::end`) and one pure machine (`Session`): the window is told (`FootClosed`, which lets go
//!   of the peek), and the page gets the keyboard back (`FocusPage`) unless something else took it.
//!   An app switch does not end it (a typed name survives), a profile switch does (a card would
//!   create in the other profile), and so does the flag going off and the bar going away
//!   (`on_release`).
//!
//! `FootModel` and its layout maths are the pure part (no GPUI): what shows for a state (nothing
//! with the tabs across the top), and which dots fit the sidebar's width. The `Foot` view is made by
//! `entity` once per window that draws the sidebar (the main window, and the peek's panel, each its
//! own: GPUI keeps it as the window's element state) and handed to `sidebar::Parts`. A window asks
//! for it on every frame the tabs are on the left, whether or not the sidebar is drawn (folded, it
//! is kept with no width); it is dropped, and a popover open in it with it, only when the tabs move
//! to the top.

use crate::platform::sys::trampoline;
use emblem_blueprint::TabsPosition;
use emblem_domain::BrowserState;
use emblem_primitives::{ProfileId, SpaceId};
use gpui::{
    Anchor as Corner, AnyElement, App, Bounds, Context, ElementId, Entity, FocusHandle, Global,
    Hsla, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, Pixels, ScrollHandle,
    SharedString, Stateful, Subscription, WeakEntity, Window, anchored, deferred, div, point,
    prelude::*, px,
};
use serde_json::json;

use crate::app::{Browser, BrowserEvent, with_browser};
use crate::menu::CardKind;
use crate::ui::guarded;
use crate::ui::icons::{Icon, icon};
use crate::ui::notice;
use crate::ui::popover::{
    self, Content, GAP_ABOVE, Key, MENU_W, Outcome, Popover, left_for, width_for,
};
use crate::ui::space_forms::{
    self, Action, Card, CardEvent, CardView, Command, Subject, action_is_current,
};
use crate::ui::space_menu;
use crate::ui::tab_row::{Look, tints};
use crate::ui::theme::Theme;
use crate::ui::window::WindowView;

// ---- the maths: sizes and what fits -------------------------------------------------------------------

/// A button of the bar: a square this many points on a side.
pub const BTN: f32 = 26.;
/// The padding at the row's sides, as the other rows of the sidebar have.
pub const PAD_X: f32 = 8.;
/// The padding above the row (under the tab list) and below it.
const PAD_TOP: f32 = 2.;
const PAD_BOTTOM: f32 = 8.;
/// The bar's height: the button and its padding. Fixed, so the list above it (`flex_1`) takes what
/// is left and `sidebar::split` and the list's height maths hold.
pub const FOOT_H: f32 = BTN + PAD_TOP + PAD_BOTTOM;
/// A dot's diameter and the distance between two dots' centres, in points. Measured on the
/// reference's pixels, all its dots are the same size (about 5.8 pt) and the current one differs
/// only in brightness (P6 tuning ruling): every dot is 6 pt, the current one is the bright one. The
/// pitch is the same at every pair, the current dot's neighbours included.
pub const DOT: f32 = 6.;
pub const DOT_PITCH: f32 = 12.;
/// The most dots the row ever shows, whatever the width and the number of spaces.
pub const MAX_DOTS: usize = 9;
/// The room kept between the dots and the buttons beside them.
const DOTS_MARGIN: f32 = 4.;
/// A button's corner radius, the sidebar rows' pill.
const BTN_R: f32 = 8.;
/// The least the dots' windowing works with: the first, a gap, the current, a gap, the last.
const MIN_CAPACITY: usize = 5;

/// `n` as an `f32` (a small count: exact).
fn f(n: usize) -> f32 {
    f32::from(u16::try_from(n).unwrap_or(u16::MAX))
}

/// A width the maths can use.
fn usable(width: f32) -> f32 {
    if width.is_finite() { width.max(0.) } else { 0. }
}

/// What a slot of the dots row is: a space's dot, or a "…" standing for the spaces left out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Slot {
    /// The dot of the space at this index of `FootModel::spaces`.
    Dot { index: usize, current: bool },
    /// "…": spaces were left out here. It opens the space menu.
    More,
}

impl Slot {
    /// The width the slot takes in the row: `DOT_PITCH`, the dot in the middle of it (so two dots'
    /// centres are a pitch apart whichever is current), which is also the width of its click target.
    pub const fn width(self) -> f32 {
        match self {
            Slot::Dot { .. } | Slot::More => DOT_PITCH,
        }
    }
}

/// The width of a row of slots.
pub fn dots_width(slots: &[Slot]) -> f32 {
    slots.iter().map(|s| s.width()).sum()
}

/// The room the dots have in a sidebar `width` points wide: what is between the downloads button and
/// the chevron, less a margin on each side.
fn dots_room(width: f32) -> f32 {
    usable(width) - 2. * (PAD_X + BTN + DOTS_MARGIN)
}

/// How many slots (dots and "…"s) fit a sidebar `width` wide, at most `MAX_DOTS`: the row holds `n`
/// when the current space's dot and `n - 1` others do.
pub fn dot_capacity(width: f32) -> usize {
    let room = dots_room(width);
    let mut n = 1;
    while n < MAX_DOTS && dots_width_of(n + 1) <= room {
        n += 1;
    }
    n
}

/// The width of `n` slots, one of them the current space's dot.
fn dots_width_of(n: usize) -> f32 {
    f(n) * DOT_PITCH
}

/// One space as the bar shows it: which, and whether it is the current one. Two small numbers and
/// no text (`Copy`): the bar draws a dot for each and never its name or icon (P6 review L3: both
/// were cloned for every space, about eleven times a frame, and read by nothing).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FootSpace {
    pub id: SpaceId,
    pub current: bool,
}

/// What the bar shows for a state. Pure: built from `BrowserState`, tested without a window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FootModel {
    /// Is there a bar at all? Not with the tabs across the top (spaces are reached by menu and ⌃1
    /// to ⌃9 there).
    pub visible: bool,
    /// The `spaces` flag is on: the dots and the chevron show (flag off: the downloads button
    /// alone, R6).
    pub spaces_on: bool,
    /// The spaces, in order; none with the flag off.
    pub spaces: Vec<FootSpace>,
}

/// What the row shows, for a sidebar of some width.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layout {
    /// The downloads button (the left one).
    pub downloads: bool,
    /// The dots and "…"s, in order, centred between the buttons.
    pub dots: Vec<Slot>,
    /// The chevron (the right one).
    pub chevron: bool,
}

/// Extra horizontal width taken on the left of the foot for the Settings gear button beside
/// Downloads (on both OSes since 2026-12-03; it was Windows only, `D-05`, `B-05`).
pub const SETTINGS_GEAR_EXTRA: f32 = BTN + 2.;

/// The foot bar layout (B-05): the Settings gear beside Downloads, its width reserved before the
/// Space dots are laid out.
#[derive(Debug, Clone, PartialEq)]
pub struct BarLayout {
    pub downloads: bool,
    pub settings: bool,
    pub dots: Vec<Slot>,
    pub chevron: bool,
    pub dots_w: f32,
    pub extra_left: f32,
}

impl BarLayout {
    /// Center x of slot `index` from the sidebar's left edge, accounting for the gear.
    pub fn dot_center_x(&self, index: usize) -> f32 {
        slot_center_x(self.dots_w, &self.dots, index) + self.extra_left / 2.
    }
}

impl FootModel {
    /// A bar that shows nothing.
    fn hidden() -> FootModel {
        FootModel {
            visible: false,
            spaces_on: false,
            spaces: Vec::new(),
        }
    }

    /// Is there a bar for this state: the tabs are on the left. `entity` asks this and nothing else
    /// (it does not build the model to read one field).
    pub fn is_visible(state: &BrowserState) -> bool {
        state.settings.tabs_position == TabsPosition::Left
    }

    pub fn of(state: &BrowserState) -> FootModel {
        if !FootModel::is_visible(state) {
            return FootModel::hidden();
        }
        let spaces_on = state.settings.flags.spaces;
        let current = state.spaces.current();
        FootModel {
            visible: true,
            spaces_on,
            spaces: if spaces_on {
                state
                    .spaces
                    .list()
                    .iter()
                    .map(|s| FootSpace {
                        id: s.id,
                        current: s.id == current,
                    })
                    .collect()
            } else {
                Vec::new()
            },
        }
    }

    /// The row for a sidebar `width` wide.
    pub fn layout(&self, width: f32) -> Layout {
        Layout {
            downloads: self.visible,
            dots: if self.visible && self.spaces_on {
                dots(&self.spaces, dot_capacity(width))
            } else {
                Vec::new()
            },
            chevron: self.visible && self.spaces_on,
        }
    }

    /// The full bar layout for a sidebar `width` wide: Downloads, the Settings gear beside it
    /// (shown with Downloads), the Space dots in what is left, the chevron.
    pub fn bar_layout(&self, width: f32) -> BarLayout {
        let extra_left = SETTINGS_GEAR_EXTRA;
        let dots_w = (usable(width) - extra_left).max(0.);
        let inner = self.layout(dots_w);
        BarLayout {
            downloads: inner.downloads,
            settings: inner.downloads,
            dots: inner.dots,
            chevron: inner.chevron,
            dots_w,
            extra_left,
        }
    }
}

/// The slots for `spaces` in a row that holds `capacity` of them. A row that holds them all shows a
/// dot each. Otherwise the first and the last space stay, a window of dots around the current space
/// shows (as wide as the room allows, centred on it where it can be), and a "…" stands for each gap
/// between the window and the first or the last. The current space is always a dot, the dots are in
/// order, and a "…" is only where a space was left out.
pub fn dots(spaces: &[FootSpace], capacity: usize) -> Vec<Slot> {
    let n = spaces.len();
    let current = spaces.iter().position(|s| s.current).unwrap_or(0);
    let dot = |index: usize| Slot::Dot {
        index,
        current: index == current,
    };
    if n <= capacity {
        return (0..n).map(dot).collect();
    }
    let capacity = capacity.max(MIN_CAPACITY);
    // What the first, the window `lo..=hi`, the last and the gaps between them take, in slots.
    let cost = |lo: usize, hi: usize| {
        let first = usize::from(lo > 0);
        let last = usize::from(hi + 1 < n);
        let gap_before = usize::from(lo >= 2);
        let gap_after = usize::from(hi + 3 <= n);
        (hi - lo + 1) + first + last + gap_before + gap_after
    };
    // The window starts at the current space and takes one more on each side while the room lasts
    // (a side that is blocked leaves the room to the other).
    let (mut lo, mut hi) = (current, current);
    loop {
        let mut grew = false;
        if lo > 0 && cost(lo - 1, hi) <= capacity {
            lo -= 1;
            grew = true;
        }
        if hi + 1 < n && cost(lo, hi + 1) <= capacity {
            hi += 1;
            grew = true;
        }
        if !grew {
            break;
        }
    }
    let mut slots = Vec::with_capacity(capacity);
    if lo > 0 {
        slots.push(dot(0));
    }
    if lo >= 2 {
        slots.push(Slot::More);
    }
    slots.extend((lo..=hi).map(dot));
    if hi + 3 <= n {
        slots.push(Slot::More);
    }
    if hi + 1 < n {
        slots.push(dot(n - 1));
    }
    slots
}

/// The x of the left edge of the first slot of `slots` in a sidebar `width` wide: the row is
/// centred between the buttons.
pub fn dots_left(width: f32, slots: &[Slot]) -> f32 {
    let region = usable(width) - 2. * (PAD_X + BTN);
    PAD_X + BTN + ((region - dots_width(slots)) / 2.).max(0.)
}

/// The x of the middle of slot `index` of `slots`, from the sidebar's left edge: where a popover
/// hangs from a dot.
pub fn slot_center_x(width: f32, slots: &[Slot], index: usize) -> f32 {
    let before: f32 = slots.iter().take(index).map(|s| s.width()).sum();
    dots_left(width, slots) + before + slots.get(index).map_or(0., |s| s.width()) / 2.
}

/// The x of the middle of the chevron, from the sidebar's left edge.
pub fn chevron_center_x(width: f32) -> f32 {
    usable(width) - PAD_X - BTN / 2.
}

/// What the downloads button runs: the Show Downloads menu item's command.
pub fn downloads_command() -> Command {
    Command {
        id: "page.open",
        params: json!({ "page": "downloads" }),
    }
}

/// What the Windows sidebar foot's Settings button runs (`Ctrl+,` / `emblem://settings`).
pub fn settings_command() -> Command {
    Command {
        id: "page.open",
        params: json!({ "page": "settings" }),
    }
}

/// What a press on the new-tab page's chip does (`open_profile_menu`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChipRoute {
    /// Nothing: the press that has just closed its menu only closes it, and with the `spaces` flag
    /// off there are no profiles to show.
    Nothing,
    /// The notice that says where the profiles are: no sidebar is drawn to show the menu.
    Notice(ChipNeeds),
    /// The menu opens at the chip.
    Open,
}

/// Why no sidebar is drawn for the chip's menu, and so what the notice says (P6 review L5: each is
/// the true thing for its case, as `window::CardNeeds` is for the menu items' cards).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChipNeeds {
    /// The person folded it away: ⌘S brings it back.
    Folded,
    /// The window is too narrow for it: ⌘S does nothing there, the window has to grow.
    Squeezed,
}

impl ChipNeeds {
    /// What the notice says on macOS (`pc == false`) or Windows (`pc == true`, parity `D-20`).
    pub const fn text_for(self, pc: bool) -> &'static str {
        match self {
            ChipNeeds::Folded => crate::ui::os_copy::for_pc(pc).chip_needs_sidebar,
            ChipNeeds::Squeezed => CHIP_NEEDS_WIDER,
        }
    }

    /// What the notice says on the current OS.
    pub const fn text(self) -> &'static str {
        self.text_for(crate::ui::os_copy::IS_WINDOWS)
    }
}

/// What a press on the chip does: `just_closed` is the press that closed the chip's menu a moment
/// ago (the same press lands on the chip), `sidebar_drawn` whether this window draws a sidebar (the
/// menu is drawn by the bar in it), `folded` whether the person folded it away (else a sidebar that
/// is not drawn was squeezed out by a narrow window).
pub fn chip_route(
    spaces_on: bool,
    sidebar_drawn: bool,
    folded: bool,
    just_closed: bool,
) -> ChipRoute {
    if just_closed || !spaces_on {
        ChipRoute::Nothing
    } else if sidebar_drawn {
        ChipRoute::Open
    } else if folded {
        ChipRoute::Notice(ChipNeeds::Folded)
    } else {
        ChipRoute::Notice(ChipNeeds::Squeezed)
    }
}

/// The strengths of the ink the dots are drawn in: the others' (dim) and the one under the pointer.
/// The current space's is the ink itself. A dot is the only per-space control left on screen, so the
/// dim ones are held to the 3:1 of a non-text control (WCAG 1.4.11) on every accent's sidebar in both
/// appearances (P6 review L1; the reference's are dimmer, about a quarter): 42 % of the light ink on
/// a dark sidebar, 52 % of the dark ink on a light one (`the_dim_dots_are_at_least_3_to_1...`).
pub const DOT_HOVER: f32 = 0.75;

/// How much of the ink a dim dot is, in the dark or the light appearance.
pub const fn dot_dim(dark: bool) -> f32 {
    if dark { 0.42 } else { 0.52 }
}

/// The colours of the dots: the current space's (bright), the others' (dim) and the one under the
/// pointer. Ink at three strengths, so they follow the sidebar's tint like the pills do.
pub fn dot_colours(theme: Theme) -> (Hsla, Hsla, Hsla) {
    let ink = Hsla::from(theme.ink);
    (
        ink,
        ink.opacity(dot_dim(theme.dark)),
        ink.opacity(DOT_HOVER),
    )
}

// ---- the keyboard hand-off: a pure machine ---------------------------------------------------------

/// What the foot tells the window (each is a `BrowserEvent`, `event_for`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Say {
    /// A popover took the keyboard: the window moves AppKit's first responder to GPUI (and, in the
    /// peek's panel, holds the peek out).
    Opened,
    /// The popover is gone: the peek is no longer held out by it.
    Closed,
    /// The page gets the keyboard back.
    FocusPage,
}

/// Every way a popover can end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ended {
    /// The person's own answer (Esc, Cancel, a row), or what it was for has gone (the profile
    /// changed under it, the foot was dropped): the popover had the keyboard, and the page gets it
    /// back at once.
    Answered,
    /// A press outside it, or a command it ran: the page gets the keyboard back at the end of the
    /// turn (`Session::settled`), unless that press or command gave it to something else (the
    /// address field takes it on a click; a new space asks for it).
    Later,
    /// The keyboard left it (a click on a page, the sidebar folding away): `elsewhere` says whether
    /// something else has it now, and then the page is not handed it (that would take it from
    /// there).
    KeyboardLeft { elsewhere: bool },
}

/// What the foot has told the window about the popover, and so what it still owes it. Pure: the
/// view asks it what to say at each end, and the tests walk every path.
#[derive(Debug, Clone, Default)]
pub struct Session {
    /// A popover has taken the keyboard and has not given it back.
    took: bool,
    /// A popover ended with `Ended::Later` and the page's share is not settled yet.
    settling: bool,
    /// The profile that was current when it opened.
    profile: Option<ProfileId>,
}

impl Session {
    /// Is a popover holding the keyboard?
    pub fn is_open(&self) -> bool {
        self.took
    }

    /// A popover opened in `profile` (or one replaced the open one: a card in place of a menu).
    pub fn took(&mut self, profile: &ProfileId) -> Say {
        self.took = true;
        self.settling = false;
        self.profile = Some(profile.clone());
        Say::Opened
    }

    /// The popover ended `how`: what to say, in order. Nothing when none was open (an end that
    /// comes twice says its words once).
    pub fn ended(&mut self, how: Ended) -> Vec<Say> {
        if !self.took {
            return Vec::new();
        }
        self.took = false;
        self.profile = None;
        let mut says = vec![Say::Closed];
        match how {
            Ended::Answered | Ended::KeyboardLeft { elsewhere: false } => {
                says.push(Say::FocusPage);
            }
            Ended::Later => self.settling = true,
            Ended::KeyboardLeft { elsewhere: true } => {}
        }
        says
    }

    /// The end of the turn after an `Ended::Later`: the page gets the keyboard unless something
    /// took it meanwhile (`elsewhere`) or another popover has opened since (it has the keyboard).
    pub fn settled(&mut self, elsewhere: bool) -> Option<Say> {
        if !std::mem::take(&mut self.settling) || self.took || elsewhere {
            return None;
        }
        Some(Say::FocusPage)
    }

    /// Is the open popover about a profile that is not the current one any more? A New Space card
    /// would create in the other profile, a space's menu names the other one's spaces.
    pub fn profile_changed(&self, now: &ProfileId) -> bool {
        self.took && self.profile.as_ref().is_some_and(|opened| opened != now)
    }
}

/// The event that says `say` for the foot of the main window (`panel` false) or of the peek's panel.
pub fn event_for(say: Say, panel: bool) -> BrowserEvent {
    match say {
        Say::Opened => BrowserEvent::FootOpened { panel },
        Say::Closed => BrowserEvent::FootClosed { panel },
        Say::FocusPage => BrowserEvent::FocusPage,
    }
}

/// Is the person gone from the app (⌘Tab, a notification, Mission Control) and not into another
/// window of it? Then the keyboard leaving the popover is no answer of theirs: a card keeps what
/// was typed. `window_active` is this window's own state; `other_window_active` whether another
/// window of the app is the key one (the peek's panel and the main window are two).
pub fn app_is_away(window_active: bool, other_window_active: bool) -> bool {
    !window_active && !other_window_active
}

// ---- the view ---------------------------------------------------------------------------------------------

/// What an open popover hangs from: pressing the same thing again closes it.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Anchor {
    Chevron,
    More,
    Dot(SpaceId),
    /// The new-tab page's chip, at these bounds in the window (`open_profile_menu`).
    Chip(Bounds<Pixels>),
    /// The sidebar's top-row button (the space's name), at these bounds in the window
    /// (`open_space_menu`, `D-01`).
    Header(Bounds<Pixels>),
}

impl Anchor {
    /// The bounds of the button a menu hangs under, in the window: those anchors draw their
    /// popover as a deferred element at the button, not inside the bar.
    fn under(self) -> Option<Bounds<Pixels>> {
        match self {
            Anchor::Chip(at) | Anchor::Header(at) => Some(at),
            Anchor::Chevron | Anchor::More | Anchor::Dot(_) => None,
        }
    }
}

/// The main window's bar, for `open_profile_menu`: the new-tab page is not in the sidebar and finds
/// the bar through this.
struct MainFoot(WeakEntity<Foot>);

impl Global for MainFoot {}

/// The bar as a view: the row, and the popover over it.
pub struct Foot {
    browser: Entity<Browser>,
    /// The main window's view, which a tab press reports to (`tab_row::run`).
    root: WeakEntity<WindowView>,
    /// Whether this bar is the peek's panel's (a window of its own, a child of the main one) and
    /// not the main window's: it takes the keyboard by making the panel the key window.
    panel: bool,
    /// The sidebar's width as the window drew it (0 while it is not drawn), for what fits and for
    /// the popover's clamp.
    width: f32,
    pop: Popover<Action, Card>,
    /// What the open popover hangs from, and the x of it. Kept past a pick (which closes the state
    /// machine), so that the card a menu row opens hangs from the same place.
    anchor: Option<(Anchor, f32)>,
    /// The open card's view and its subscription.
    card: Option<Entity<CardView>>,
    _card: Option<Subscription>,
    /// What the open card was about when it opened (`space_forms::subject`): its answer runs only
    /// if it is still about that.
    about: Option<Subject>,
    /// The open menu's scroll state (a menu taller than the room scrolls).
    menu_scroll: ScrollHandle,
    /// What the popover's keys go to (a menu's rows have no focus of their own).
    focus: FocusHandle,
    /// The press that has just closed the popover, so that the button it landed on does not open it
    /// again at once (a second press on the chevron closes its menu).
    closed_by_press: Option<Anchor>,
    /// What the window has been told of the popover (`Session`): the one place that knows whether
    /// it owes the page the keyboard.
    session: Session,
    _focus_out: Subscription,
    /// The peek's panel only: losing the key window lets go of the peek (`FootClosed`).
    _active: Option<Subscription>,
    /// The browser changing: a profile switch closes the popover (`state_changed`).
    _watch: Subscription,
    /// This bar being dropped (the tabs moved to the top, the panel's window closed) ends a popover
    /// that is open in it (`released`).
    _release: Subscription,
}

/// The bar's view for this window, or `None` when there is no bar (the tabs are across the top): the
/// window's own state for it is dropped then, and a popover that was open goes with it. `width` is
/// the sidebar's width in this window; `panel` says whether the window is the peek's panel. Call it
/// before reading the browser's state for the frame (it needs the app mutably).
pub fn entity(
    window: &mut Window,
    cx: &mut App,
    browser: &Entity<Browser>,
    root: WeakEntity<WindowView>,
    width: f32,
    panel: bool,
) -> Option<Entity<Foot>> {
    if !FootModel::is_visible(browser.read(cx).state()) {
        return None;
    }
    let browser = browser.clone();
    let foot = window.use_keyed_state("sidebar-foot", cx, move |window, cx| {
        Foot::new(browser, root, panel, window, cx)
    });
    foot.update(cx, |foot, _| foot.width = usable(width));
    // The main window's bar is where the new-tab page's chip finds it (set when it changes: setting
    // a global every frame would queue an effect every frame).
    if !panel
        && cx
            .try_global::<MainFoot>()
            .is_none_or(|g| g.0.entity_id() != foot.entity_id())
    {
        cx.set_global(MainFoot(foot.downgrade()));
    }
    Some(foot)
}

/// The bar as the element `Parts` carries.
pub fn part(foot: &Option<Entity<Foot>>) -> Option<AnyElement> {
    foot.as_ref().map(|f| f.clone().into_any_element())
}

/// Opens the profile menu under `anchor` (the bounds of the new-tab page's chip, in the window):
/// the profiles with a check on the current one, New Profile…, Rename Profile…, Delete Profile….
/// It is the main window's bar that shows it, at the chip; with the sidebar folded away or squeezed
/// out there is no bar to draw it and a notice says where the profiles are. Runs under the guard.
pub fn open_profile_menu(window: &mut Window, cx: &mut App, anchor: Bounds<Pixels>) {
    trampoline::guard(|| {
        let Some(foot) = cx.try_global::<MainFoot>().and_then(|g| g.0.upgrade()) else {
            return;
        };
        foot.update(cx, |foot, cx| foot.open_chip_menu(anchor, window, cx));
    });
}

/// Opens the Spaces menu under `anchor` (the bounds of the sidebar's top-row button, in the window):
/// the same menu as the chevron's. It is the main window's bar that shows it. Runs under the guard.
pub fn open_space_menu(window: &mut Window, cx: &mut App, anchor: Bounds<Pixels>) {
    trampoline::guard(|| {
        let Some(foot) = cx.try_global::<MainFoot>().and_then(|g| g.0.upgrade()) else {
            return;
        };
        foot.update(cx, |foot, cx| foot.open_header_menu(anchor, window, cx));
    });
}

/// Whether the top-row button's menu (or a card it opened) is open now, so the button looks pressed.
pub fn header_menu_open(foot: &Option<Entity<Foot>>, cx: &App) -> bool {
    foot.as_ref().is_some_and(|f| f.read(cx).header_menu_open())
}

impl Foot {
    fn new(
        browser: Entity<Browser>,
        root: WeakEntity<WindowView>,
        panel: bool,
        window: &mut Window,
        cx: &mut Context<Foot>,
    ) -> Foot {
        let focus = cx.focus_handle();
        // The keyboard leaving the popover (a click on a page takes it, the sidebar folds away)
        // ends it, unless the person only switched to another app.
        let out = cx.on_focus_out(&focus, window, |this, _, window, cx| {
            trampoline::guard(|| this.focus_left(window, cx));
        });
        // In the peek's panel the popover is out only while the panel is the key window: a press
        // on the page makes the main window key, and the sidebar is no longer held out.
        let active = panel.then(|| {
            cx.observe_window_activation(window, |this, window, cx| {
                trampoline::guard(|| this.window_activation(window.is_window_active(), cx));
            })
        });
        let watch = cx.observe(&browser, |this, _, cx| {
            trampoline::guard(|| this.state_changed(cx));
        });
        let release = cx.on_release(|this: &mut Foot, cx: &mut App| {
            trampoline::guard(|| this.released(cx));
        });
        Foot {
            browser,
            root,
            panel,
            width: 0.,
            pop: Popover::default(),
            anchor: None,
            card: None,
            _card: None,
            about: None,
            menu_scroll: ScrollHandle::new(),
            focus,
            closed_by_press: None,
            session: Session::default(),
            _focus_out: out,
            _active: active,
            _watch: watch,
            _release: release,
        }
    }

    /// The sidebar's width, or the default's before the window has said.
    fn sidebar_w(&self) -> f32 {
        if self.width > 0. {
            self.width
        } else {
            crate::ui::layout::SIDEBAR_W
        }
    }

    /// The model for the state as it is.
    fn model(&self, cx: &App) -> FootModel {
        FootModel::of(self.browser.read(cx).state())
    }

    // ---- opening and closing ------------------------------------------------------------------

    /// The one place a popover ends, whatever the way (`Ended`): its state, its card and what it
    /// was about are forgotten, the window is told (`FootClosed`: the peek is not held out any
    /// more), and the page gets the keyboard back when `Session` says it is owed (`FocusPage`).
    /// Ending a popover that is not open says nothing, so a path that ends twice is harmless.
    fn end(&mut self, how: Ended, cx: &mut Context<Foot>) {
        self.pop.close();
        self.anchor = None;
        self.card = None;
        self._card = None;
        self.about = None;
        for say in self.session.ended(how) {
            self.say(say, cx);
        }
        cx.notify();
    }

    /// The popover ended by the person's own answer, or by what it was for going: the page gets the
    /// keyboard back now.
    fn finish(&mut self, cx: &mut Context<Foot>) {
        self.end(Ended::Answered, cx);
    }

    /// The popover ended by a press outside it or by a command it ran: it closes now, and the page
    /// gets the keyboard at the end of the turn unless that press or command gave it to something
    /// else (the address field: a click on it, or a new space asking for it).
    fn end_later(&mut self, window: &mut Window, cx: &mut Context<Foot>) {
        self.end(Ended::Later, cx);
        cx.defer_in(window, |this, window, cx| {
            trampoline::guard(|| this.settle(window, cx));
        });
    }

    /// The end of the turn after `end_later`.
    fn settle(&mut self, window: &mut Window, cx: &mut Context<Foot>) {
        self.closed_by_press = None;
        let elsewhere = self.keyboard_is_elsewhere(window, cx);
        if let Some(say) = self.session.settled(elsewhere) {
            self.say(say, cx);
        }
    }

    /// Says `say` to the window (it is heard at the end of the current update).
    fn say(&self, say: Say, cx: &mut Context<Foot>) {
        let event = event_for(say, self.panel);
        self.browser.update(cx, |_, cx| cx.emit(event));
    }

    /// Does something other than this popover have the keyboard (GPUI focus)? The popover's own
    /// are its menu handle, its card and the card's name field; nothing focused is not "elsewhere".
    fn keyboard_is_elsewhere(&self, window: &Window, cx: &App) -> bool {
        let Some(focused) = window.focused(cx) else {
            return false;
        };
        focused != self.focus
            && !self
                .card
                .as_ref()
                .is_some_and(|card| card.read(cx).owns(&focused, cx))
    }

    /// The keyboard left the popover (GPUI's `on_focus_out`). An app switch is not an answer: the
    /// popover stays as it is, the typed name with it, and has the keyboard when the person comes
    /// back. Anything else (a click on a page, the sidebar folding away with ⌘S) ends it.
    fn focus_left(&mut self, window: &mut Window, cx: &mut Context<Foot>) {
        if !self.session.is_open() {
            return;
        }
        let other = some_window_is_active(cx);
        if app_is_away(window.is_window_active(), other) {
            return;
        }
        let elsewhere = self.keyboard_is_elsewhere(window, cx);
        self.end(Ended::KeyboardLeft { elsewhere }, cx);
    }

    /// The browser changed: a popover opened in another profile than the current one closes (a card
    /// would make its space or profile in the one now showing), and so does one that is open when
    /// the `spaces` flag goes off (the bar stays, with the downloads button alone).
    fn state_changed(&mut self, cx: &mut Context<Foot>) {
        if !self.session.is_open() {
            return;
        }
        let state = self.browser.read(cx).state();
        let now = state.profiles.current().clone();
        let gone = !state.settings.flags.spaces;
        if gone || self.session.profile_changed(&now) {
            self.end(Ended::Answered, cx);
        }
    }

    /// The bar is being dropped (the tabs moved to the top, the panel's window closed): a popover
    /// open in it ends with it, and the window is told. The popover had the keyboard and its
    /// handles go with it, so the main window's page gets it back; the panel's window gives the key
    /// back by itself.
    fn released(&mut self, cx: &mut App) {
        let how = if self.panel {
            Ended::KeyboardLeft { elsewhere: true }
        } else {
            Ended::Answered
        };
        for say in self.session.ended(how) {
            let event = event_for(say, self.panel);
            self.browser.update(cx, |_, cx| cx.emit(event));
        }
    }

    /// The peek's panel became the key window or stopped being it while a popover is open. Leaving
    /// for another app does not let go of the peek: the person is coming back to the card.
    fn window_activation(&mut self, active: bool, cx: &mut Context<Foot>) {
        if !self.session.is_open() {
            return;
        }
        if !active && app_is_away(false, some_window_is_active(cx)) {
            return;
        }
        let panel = self.panel;
        self.browser.update(cx, |_, cx| {
            cx.emit(if active {
                BrowserEvent::FootOpened { panel }
            } else {
                BrowserEvent::FootClosed { panel }
            });
        });
    }

    /// AppKit's side of taking the keyboard: the window brings the main window forward if it is
    /// not, and the window moves the first responder (`HostView::focus_gpui` in the main window,
    /// `Overlay::make_key` for the peek's panel, which also holds the peek out), as it does for
    /// its other text entries. GPUI focus is the caller's.
    fn announce_keyboard(&mut self, window: &mut Window, cx: &mut Context<Foot>) {
        if !self.panel && !window.is_window_active() {
            window.activate_window();
        }
        let profile = self.browser.read(cx).state().profiles.current().clone();
        let say = self.session.took(&profile);
        self.say(say, cx);
    }

    /// Takes the keyboard for the popover's own keys (a menu's rows have no focus of their own).
    fn take_keyboard(&mut self, window: &mut Window, cx: &mut Context<Foot>) {
        window.focus(&self.focus, cx);
        self.announce_keyboard(window, cx);
    }

    fn open_menu(
        &mut self,
        anchor: Anchor,
        x: f32,
        rows: Vec<popover::Row<Action>>,
        window: &mut Window,
        cx: &mut Context<Foot>,
    ) {
        if rows.is_empty() {
            return;
        }
        self.card = None;
        self._card = None;
        self.about = None;
        self.menu_scroll = ScrollHandle::new();
        self.anchor = Some((anchor, x));
        // The menu opens scrolled to its checked row (the current space), which with 32 spaces may be
        // far down the list (P6 review L2). The offset is set directly: asking GPUI to scroll to an
        // item is spent on the frame the area first appears, when it has no size yet.
        let offset = popover::opening_offset(&rows, self.menu_max_h(window));
        self.menu_scroll.set_offset(point(px(0.), px(-offset)));
        self.pop.open_menu(x, rows);
        self.take_keyboard(window, cx);
        cx.notify();
    }

    fn open_card(
        &mut self,
        anchor: Anchor,
        x: f32,
        card: &Card,
        window: &mut Window,
        cx: &mut Context<Foot>,
    ) {
        let (spec, about) = {
            let state = self.browser.read(cx).state();
            (
                space_forms::spec(card, state),
                space_forms::subject(card, state),
            )
        };
        let Some(spec) = spec else {
            // What the card is about has gone (a script deleted it since the menu opened): the
            // menu that led here is closed already, so close what is left and hand the page the
            // keyboard, as any other end of a popover does.
            self.finish(cx);
            return;
        };
        let width = width_for(space_forms::CARD_W, self.sidebar_w());
        let view = cx.new(|cx| CardView::new(spec, width, window, cx));
        let sub = cx.subscribe_in(&view, window, |this, _, e: &CardEvent, window, cx| {
            trampoline::guard(|| this.on_card(e, window, cx));
        });
        self.card = Some(view);
        self._card = Some(sub);
        self.about = about;
        self.pop.open_card(x, card.clone());
        self.anchor = Some((anchor, x));
        // The card has put the keyboard in its own field already (GPUI side).
        self.announce_keyboard(window, cx);
        cx.notify();
    }

    /// A card for the bar's menu item `kind` (New Space…, Rename “X”…, New Profile…, Rename
    /// Profile…, Delete Profile…): the card the bar's own menus open, hung from the chevron.
    pub fn open_kind(&mut self, kind: CardKind, window: &mut Window, cx: &mut Context<Foot>) {
        let card = space_forms::card_for(kind, self.browser.read(cx).state());
        let x = chevron_center_x(self.sidebar_w());
        self.open_card(Anchor::Chevron, x, &card, window, cx);
    }

    /// Opens the profile menu at the new-tab page's chip (`open_profile_menu`). With no sidebar
    /// drawn in this window (folded away, squeezed out) there is nothing to draw it: the notice says
    /// where the profiles are. Pressing the chip again while its menu is open only closes it.
    fn open_chip_menu(&mut self, at: Bounds<Pixels>, window: &mut Window, cx: &mut Context<Foot>) {
        let just_closed = matches!(self.closed_by_press, Some(Anchor::Chip(_)));
        let (spaces_on, folded) = {
            let state = self.browser.read(cx).state();
            (state.settings.flags.spaces, state.sidebar_folded)
        };
        match chip_route(spaces_on, self.width > 0., folded, just_closed) {
            ChipRoute::Nothing => {}
            ChipRoute::Notice(needs) => {
                with_browser(&self.browser, cx, |b, cx| {
                    b.show_notice(notice::Notice::info(needs.text()), cx);
                });
            }
            ChipRoute::Open => {
                let rows = space_menu::profile_rows(self.browser.read(cx).state());
                let x = f32::from(at.center().x);
                self.open_menu(Anchor::Chip(at), x, rows, window, cx);
            }
        }
    }

    /// Opens the Spaces menu under the sidebar's top-row button. Pressing the button again while its
    /// menu is open only closes it.
    fn open_header_menu(
        &mut self,
        at: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Foot>,
    ) {
        if matches!(self.closed_by_press, Some(Anchor::Header(_))) {
            return;
        }
        let state = self.browser.read(cx).state();
        let rows = space_menu::rows(state, state.spaces.current());
        let x = f32::from(at.center().x);
        self.open_menu(Anchor::Header(at), x, rows, window, cx);
    }

    /// Whether the menu under the top-row button (or a card it led to) is open.
    fn header_menu_open(&self) -> bool {
        self.pop.is_open() && matches!(self.anchor, Some((Anchor::Header(_), _)))
    }

    /// Opens `card` where the popover that is open (or was, a moment ago) hangs from.
    fn open_here(&mut self, card: &Card, window: &mut Window, cx: &mut Context<Foot>) {
        let (anchor, x) = self.hung_from();
        self.open_card(anchor, x, card, window, cx);
    }

    /// Where the popover that is open (or was, a moment ago) hangs from; the chevron when none.
    fn hung_from(&self) -> (Anchor, f32) {
        self.anchor
            .unwrap_or((Anchor::Chevron, chevron_center_x(self.sidebar_w())))
    }

    /// What a card said.
    fn on_card(&mut self, e: &CardEvent, window: &mut Window, cx: &mut Context<Foot>) {
        match e {
            CardEvent::Run(command) => {
                // The card answers for what it was opened about: a Delete card for a space that
                // went, or whose id another space has taken since, runs nothing.
                if !self.card_is_current(cx) {
                    self.finish(cx);
                    return;
                }
                // The command runs with the card still open. Answered, the card closes (and the
                // page gets the keyboard at the end of the turn, unless the command asked for the
                // address field: a new space opens a blank tab). Refused (the 33rd space, a profile
                // while a private tab is open: the notice bar says why), the card stays as it is,
                // with what was typed (P5 review M2).
                if self.run(command, window, cx) {
                    self.end_later(window, cx);
                } else if let Some(card) = self.card.clone() {
                    card.update(cx, |card, cx| card.refused(window, cx));
                }
            }
            CardEvent::Close => self.finish(cx),
            CardEvent::Open(card) => self.open_here(card, window, cx),
        }
    }

    /// Is the open card still about what it was opened about?
    fn card_is_current(&self, cx: &App) -> bool {
        match self.pop.content() {
            Some(Content::Card(card)) => {
                space_forms::card_is_current(card, &self.about, self.browser.read(cx).state())
            }
            _ => false,
        }
    }

    /// Runs `command` as a press of the sidebar does (`Browser::ui`, under the guard), then tells
    /// the window (`tab_clicked`: an edit in the address field ends). True when the engine answered
    /// it; false when it refused (the notice bar has said why).
    fn run(&self, command: &Command, window: &mut Window, cx: &mut Context<Foot>) -> bool {
        let app: &mut App = cx;
        let answered = with_browser(&self.browser, app, |b, cx| {
            b.ui(command.id, command.params.clone(), cx)
        })
        .is_some();
        let _gone = self.root.update(app, |root, cx| {
            trampoline::guard(|| root.tab_clicked(window, cx));
        });
        answered
    }

    /// A row of the menu was chosen (clicked, or Return on it).
    fn act(&mut self, action: Action, window: &mut Window, cx: &mut Context<Foot>) {
        // A row for a space or a profile that has gone since the menu opened runs nothing.
        if !action_is_current(&action, self.browser.read(cx).state()) {
            self.finish(cx);
            return;
        }
        match &action {
            Action::Open(card) => self.open_here(card, window, cx),
            other => {
                self.finish(cx);
                if let Some(command) = other.command() {
                    self.run(&command, window, cx);
                }
            }
        }
    }

    // ---- presses --------------------------------------------------------------------------------

    /// A left press on the downloads button: the Downloads page, as the menu item opens it.
    fn pressed_downloads(&mut self, window: &mut Window, cx: &mut Context<Foot>) {
        if self.session.is_open() {
            self.end_later(window, cx);
        }
        self.run(&downloads_command(), window, cx);
    }

    /// A left press on the Windows Settings button: opens `emblem://settings`.
    fn pressed_settings(&mut self, window: &mut Window, cx: &mut Context<Foot>) {
        if self.session.is_open() {
            self.end_later(window, cx);
        }
        self.run(&settings_command(), window, cx);
    }

    /// A left press on a dot: the space is entered (nothing for the current one).
    fn pressed_dot(&mut self, space: SpaceId, window: &mut Window, cx: &mut Context<Foot>) {
        let current = self.browser.read(cx).state().spaces.current();
        if space == current {
            return;
        }
        if self.session.is_open() {
            self.end_later(window, cx);
        }
        self.run(&space_forms::enter(space), window, cx);
    }

    /// A left press on the chevron or on a "…": the space menu about the current space.
    fn pressed_menu(
        &mut self,
        anchor: Anchor,
        x: f32,
        window: &mut Window,
        cx: &mut Context<Foot>,
    ) {
        if self.closed_by_press == Some(anchor) {
            return;
        }
        let state = self.browser.read(cx).state();
        let rows = space_menu::rows(state, state.spaces.current());
        self.open_menu(anchor, x, rows, window, cx);
    }

    /// A right press on a dot: the space menu about that space.
    fn context(&mut self, space: SpaceId, x: f32, window: &mut Window, cx: &mut Context<Foot>) {
        let rows = space_menu::rows(self.browser.read(cx).state(), space);
        self.open_menu(Anchor::Dot(space), x, rows, window, cx);
    }

    /// A press outside the popover: it closes, and a button that the same press lands on does not
    /// open it again. The popover had the keyboard (AppKit's first responder is the GPUI view):
    /// unless the press gives it to something else (the address field takes it on a click), the
    /// page gets it back at the end of the turn, so that a click on a tab or on the sidebar's blank
    /// does not leave the page without keys.
    fn pressed_outside(&mut self, window: &mut Window, cx: &mut Context<Foot>) {
        self.closed_by_press = self.anchor.map(|(anchor, _)| anchor);
        self.end_later(window, cx);
    }

    fn key_down(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Foot>) {
        if !self.pop.is_open() || e.keystroke.modifiers.modified() {
            return;
        }
        let Some(key) = Key::named(&e.keystroke.key) else {
            return;
        };
        match self.pop.key(key) {
            Outcome::Nothing => return,
            Outcome::Moved => {
                // The row that has the focus is brought into view (a menu that scrolls).
                let max_h = self.menu_max_h(window);
                if let Some(row) = self.pop.focus().and_then(|f| self.scroll_row(f, max_h)) {
                    self.menu_scroll.scroll_to_item(row);
                }
                cx.notify();
            }
            Outcome::Closed => self.finish(cx),
            Outcome::Picked(action) => self.act(action, window, cx),
        }
        cx.stop_propagation();
    }

    /// The tallest the open popover may be in this window.
    fn menu_max_h(&self, window: &Window) -> f32 {
        let window_h = f32::from(window.viewport_size().height);
        match self.anchor.and_then(|(anchor, _)| anchor.under()) {
            Some(at) => popover::max_height_below(window_h, f32::from(at.bottom())),
            None => popover::max_height(window_h, FOOT_H + GAP_ABOVE),
        }
    }

    /// The index of row `row` among the rows that scroll (`None` for a pinned row, which is
    /// always in view).
    fn scroll_row(&self, row: usize, max_h: f32) -> Option<usize> {
        match self.pop.content()? {
            Content::Menu { rows, .. } => popover::scroll_index(rows, row, max_h),
            Content::Card(_) => None,
        }
    }

    fn pick(&mut self, index: usize, window: &mut Window, cx: &mut Context<Foot>) {
        if let Some(pick) = self.pop.pick(index) {
            self.act(pick, window, cx);
        }
    }

    // ---- drawing --------------------------------------------------------------------------------

    /// A button of the row: a rounded square that takes the sidebar's hover pill (the same veil a
    /// tab row takes), or its selected pill when `on` (its menu is open).
    fn button(id: impl Into<ElementId>, on: bool, theme: Theme) -> Stateful<gpui::Div> {
        let pills = tints(Look::Side, theme);
        div()
            .id(id)
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(BTN))
            .rounded(px(BTN_R))
            .when(on, |d| d.bg(pills.selected))
            .when(!on, |d| d.hover(|s| s.bg(pills.hover)))
    }

    /// One slot of the dots row: a click target `Slot::width` wide and as high as a button, with the
    /// dot in its middle. `x` is where a menu hangs from it.
    fn dot_cell(
        &self,
        at: usize,
        slot: Slot,
        spaces: &[FootSpace],
        x: f32,
        theme: Theme,
        cx: &mut Context<Foot>,
    ) -> AnyElement {
        let (bright, dim, hover) = dot_colours(theme);
        let group = SharedString::from(format!("foot-dot-{at}"));
        let cell = div()
            .id(("foot-dot", at))
            .group(group.clone())
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .w(px(slot.width()))
            .h(px(BTN));
        match slot {
            Slot::Dot { index, current } => {
                let dot = div()
                    .size(px(DOT))
                    .rounded_full()
                    .bg(if current { bright } else { dim })
                    .when(!current, |d| d.group_hover(group, move |s| s.bg(hover)));
                let cell = cell.child(dot);
                match spaces.get(index).map(|s| s.id) {
                    Some(id) => cell
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(guarded(
                                move |this: &mut Foot,
                                      _: &MouseDownEvent,
                                      window: &mut Window,
                                      cx: &mut Context<Foot>| {
                                    this.pressed_dot(id, window, cx);
                                },
                            )),
                        )
                        .on_mouse_down(
                            MouseButton::Right,
                            cx.listener(guarded(
                                move |this: &mut Foot,
                                      _: &MouseDownEvent,
                                      window: &mut Window,
                                      cx: &mut Context<Foot>| {
                                    this.context(id, x, window, cx);
                                },
                            )),
                        )
                        .into_any_element(),
                    None => cell.into_any_element(),
                }
            }
            Slot::More => cell
                .text_size(px(11.))
                .text_color(theme.ink_dim)
                .child("\u{2026}")
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(guarded(
                        move |this: &mut Foot,
                              _: &MouseDownEvent,
                              window: &mut Window,
                              cx: &mut Context<Foot>| {
                            this.pressed_menu(Anchor::More, x, window, cx);
                        },
                    )),
                )
                .into_any_element(),
        }
    }

    /// The popover over the row, when one is open.
    fn popover(&self, theme: Theme, window: &Window, cx: &mut Context<Foot>) -> Option<AnyElement> {
        let anchor = self.pop.anchor()?;
        let sidebar = self.sidebar_w();
        let bottom = FOOT_H + GAP_ABOVE;
        // The new-tab page's chip menu hangs under the chip and the top-row button's under the
        // button, in window coordinates; the rest hang above the bar, inside the sidebar.
        let chip = self.anchor.and_then(|(anchor, _)| anchor.under());
        let max_h = self.menu_max_h(window);
        let place = |width: f32| match chip {
            None => popover::panel(
                left_for(anchor, width, sidebar),
                width,
                bottom,
                max_h,
                theme,
            ),
            Some(_) => popover::surface(width, max_h, theme),
        };
        let frame = match self.pop.content()? {
            Content::Menu { rows, .. } => {
                let width = width_for(MENU_W, sidebar);
                let body = popover::menu(
                    rows,
                    self.pop.focus(),
                    theme,
                    &self.menu_scroll,
                    max_h,
                    |i, row| {
                        row.on_mouse_move(cx.listener(guarded(
                            move |this: &mut Foot,
                                  _: &MouseMoveEvent,
                                  _: &mut Window,
                                  cx: &mut Context<Foot>| {
                                if this.pop.hover(i) {
                                    cx.notify();
                                }
                            },
                        )))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(guarded(
                                move |this: &mut Foot,
                                      _: &MouseDownEvent,
                                      window: &mut Window,
                                      cx: &mut Context<Foot>| {
                                    this.pick(i, window, cx);
                                    cx.stop_propagation();
                                },
                            )),
                        )
                    },
                );
                place(width).child(body)
            }
            Content::Card(_) => {
                let panel = place(width_for(space_forms::CARD_W, sidebar));
                match &self.card {
                    Some(card) => panel.child(card.clone()),
                    None => panel,
                }
            }
        };
        let frame = frame
            .track_focus(&self.focus)
            .on_key_down(cx.listener(guarded(
                |this: &mut Foot, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Foot>| {
                    this.key_down(e, window, cx)
                },
            )))
            .on_mouse_down_out(cx.listener(guarded(
                |this: &mut Foot,
                 _: &MouseDownEvent,
                 window: &mut Window,
                 cx: &mut Context<Foot>| this.pressed_outside(window, cx),
            )));
        Some(match chip {
            None => frame.into_any_element(),
            Some(at) => deferred(
                anchored()
                    .anchor(Corner::TopLeft)
                    .attach(at, Corner::BottomLeft)
                    .offset(point(px(0.), px(CHIP_GAP)))
                    .child(frame),
            )
            .into_any_element(),
        })
    }
}

/// The gap between the chip and the menu under it, in points.
const CHIP_GAP: f32 = 4.;

/// What the notice says when the chip is pressed and the sidebar is folded away (⌘S shows it), and
/// when the window is too narrow for it (⌘S does nothing: the window has to grow).
pub const CHIP_NEEDS_SIDEBAR: &str = "Show the sidebar (\u{2318}S) to switch profiles.";
pub const CHIP_NEEDS_WIDER: &str =
    "The window is too narrow for the sidebar. Make it wider to switch profiles.";

/// Is a window of the app the key one? The window being updated counts through its own state
/// (`Window::is_window_active`); this asks the others (the update of a window that is being
/// updated fails, which reads as "not active": the caller has already asked it).
fn some_window_is_active(cx: &mut App) -> bool {
    cx.windows().into_iter().any(|handle| {
        cx.update_window(handle, |_, window, _| window.is_window_active())
            .unwrap_or(false)
    })
}

impl Render for Foot {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::for_appearance(window.appearance());
        let model = self.model(cx);
        let width = self.sidebar_w();
        let bar = model.bar_layout(width);
        let dim = Hsla::from(theme.ink_dim);
        let open_from = self.pop.anchor().and(self.anchor).map(|(a, _)| a);
        let downloads = bar.downloads.then(|| {
            Foot::button("foot-downloads", false, theme)
                .child(icon(Icon::Download, px(ICON), dim))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(guarded(
                        |this: &mut Foot,
                         _: &MouseDownEvent,
                         window: &mut Window,
                         cx: &mut Context<Foot>| {
                            this.pressed_downloads(window, cx);
                        },
                    )),
                )
        });
        let settings = bar.settings.then(|| {
            Foot::button("foot-settings", false, theme)
                .child(icon(Icon::Settings, px(ICON), dim))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(guarded(
                        |this: &mut Foot,
                         _: &MouseDownEvent,
                         window: &mut Window,
                         cx: &mut Context<Foot>| {
                            this.pressed_settings(window, cx);
                        },
                    )),
                )
        });
        let dots: Vec<AnyElement> = bar
            .dots
            .iter()
            .enumerate()
            .map(|(i, slot)| {
                let x = bar.dot_center_x(i);
                self.dot_cell(i, *slot, &model.spaces, x, theme, cx)
            })
            .collect();
        let chevron = bar.chevron.then(|| {
            let x = chevron_center_x(width);
            let on = matches!(open_from, Some(Anchor::Chevron));
            Foot::button("foot-chevron", on, theme)
                .child(icon(Icon::ChevronDown, px(ICON), dim))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(guarded(
                        move |this: &mut Foot,
                              _: &MouseDownEvent,
                              window: &mut Window,
                              cx: &mut Context<Foot>| {
                            this.pressed_menu(Anchor::Chevron, x, window, cx);
                        },
                    )),
                )
        });
        let left_buttons = (downloads.is_some() || settings.is_some()).then(|| {
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(2.))
                .children(downloads)
                .children(settings)
        });
        let row = div()
            .flex()
            .items_center()
            .w_full()
            .h_full()
            .overflow_hidden()
            .px(px(PAD_X))
            .pt(px(PAD_TOP))
            .pb(px(PAD_BOTTOM))
            .children(left_buttons)
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_w(px(0.))
                    .items_center()
                    .justify_center()
                    .overflow_hidden()
                    .children(dots),
            )
            .children(chevron);
        div()
            .id("sidebar-foot")
            .relative()
            .flex_none()
            .w_full()
            .h(px(FOOT_H))
            .child(row)
            .children(self.popover(theme, window, cx))
    }
}

/// The size of the downloads and chevron icons, in points.
const ICON: f32 = 16.;

#[cfg(test)]
mod tests {
    use super::*;
    use emblem_domain::{Profile, Profiles, Space, Spaces};
    use emblem_primitives::ProfileId;

    use crate::ui::layout::{SIDEBAR_MAX, SIDEBAR_MIN, SIDEBAR_W};

    fn space(id: u64, name: &str, icon: &str) -> Space {
        Space {
            id: SpaceId::from_raw(id),
            name: name.to_owned(),
            icon: icon.to_owned(),
            shares_sign_ins: true,
            accent: 0,
        }
    }

    /// A state with the flag on and `n` spaces (the second onward called "Space N"), `current`
    /// (1-based) entered, and `profiles` as (id, name) pairs with Personal current.
    fn state(n: u64, current: u64, profiles: &[(&str, &str)]) -> BrowserState {
        let mut st = BrowserState::default();
        st.settings.flags.spaces = true;
        let mut list = vec![space(1, "Personal", "🏠")];
        list.extend((2..=n).map(|k| space(k, &format!("Space {k}"), "💼")));
        st.spaces = Spaces::from_parts(list, SpaceId::from_raw(current));
        st.profiles = Profiles::from_parts(
            profiles
                .iter()
                .map(|(id, name)| Profile {
                    id: ProfileId::parse(id).unwrap(),
                    name: (*name).to_owned(),
                })
                .collect(),
            ProfileId::personal(),
        );
        st
    }

    fn dot_indices(slots: &[Slot]) -> Vec<usize> {
        slots
            .iter()
            .filter_map(|s| match s {
                Slot::Dot { index, .. } => Some(*index),
                Slot::More => None,
            })
            .collect()
    }

    // ---- what the bar shows ----------------------------------------------------------------------

    /// R6: with the `spaces` flag off the bar is the downloads button alone, at every width: no
    /// dots, no chevron.
    #[test]
    fn with_the_flag_off_the_bar_is_the_downloads_button_alone() {
        let mut st = state(3, 1, &[("personal", "Personal"), ("p2", "Work")]);
        st.settings.flags.spaces = false;
        let model = FootModel::of(&st);
        assert!(model.visible && !model.spaces_on);
        assert!(model.spaces.is_empty());
        for width in [SIDEBAR_MIN, SIDEBAR_W, SIDEBAR_MAX] {
            assert_eq!(
                model.layout(width),
                Layout {
                    downloads: true,
                    dots: Vec::new(),
                    chevron: false
                },
                "{width}"
            );
        }
        // The default state has the flag off: the bar is that button.
        let default = FootModel::of(&BrowserState::default());
        assert!(default.visible && !default.spaces_on);
        assert!(!default.layout(SIDEBAR_W).chevron);
    }

    #[test]
    fn with_the_tabs_across_the_top_there_is_no_bar() {
        let mut st = state(3, 1, &[]);
        st.settings.tabs_position = TabsPosition::Top;
        assert_eq!(FootModel::of(&st), FootModel::hidden());
        let hidden = FootModel::of(&st).layout(SIDEBAR_W);
        assert_eq!(
            hidden,
            Layout {
                downloads: false,
                dots: Vec::new(),
                chevron: false
            }
        );
        st.settings.tabs_position = TabsPosition::Left;
        assert!(FootModel::of(&st).visible);
    }

    /// One row per state of the bar: what the model says for each situation the sidebar can be in.
    #[test]
    fn the_model_has_a_row_for_each_state() {
        let mut top = state(3, 1, &[]);
        top.settings.tabs_position = TabsPosition::Top;
        let mut off = state(3, 1, &[]);
        off.settings.flags.spaces = false;
        /// What the model should say: visible, flag on, how many spaces, the buttons that show at the
        /// default width (downloads, dots, chevron).
        struct Case {
            name: &'static str,
            state: BrowserState,
            want: (bool, bool, usize, (bool, usize, bool)),
        }
        let case = |name, state, want| Case { name, state, want };
        let rows = [
            case("tabs on top", top, (false, false, 0, (false, 0, false))),
            case("flag off", off, (true, false, 0, (true, 0, false))),
            case(
                "one space",
                state(1, 1, &[]),
                (true, true, 1, (true, 1, true)),
            ),
            case(
                "three spaces",
                state(3, 2, &[]),
                (true, true, 3, (true, 3, true)),
            ),
            case(
                "nine spaces",
                state(9, 1, &[]),
                (true, true, 9, (true, 9, true)),
            ),
            case(
                "32 spaces",
                state(32, 1, &[]),
                (true, true, 32, (true, MAX_DOTS, true)),
            ),
        ];
        for Case { name, state, want } in rows {
            let model = FootModel::of(&state);
            let layout = model.layout(SIDEBAR_W);
            assert_eq!(
                (
                    model.visible,
                    model.spaces_on,
                    model.spaces.len(),
                    (layout.downloads, layout.dots.len(), layout.chevron)
                ),
                want,
                "{name}"
            );
        }
    }

    #[test]
    fn the_current_space_is_marked_and_ids_are_as_given() {
        let st = state(3, 2, &[]);
        let model = FootModel::of(&st);
        let marked: Vec<bool> = model.spaces.iter().map(|s| s.current).collect();
        assert_eq!(marked, [false, true, false]);
        let ids: Vec<SpaceId> = model.spaces.iter().map(|s| s.id).collect();
        assert_eq!(ids, [1, 2, 3].map(SpaceId::from_raw));
    }

    /// P6 review L3: the model holds no text and nothing is built twice. A space is two small numbers
    /// (`Copy`: re-adding a name or an icon, which nothing reads, stops this compiling), the bar's
    /// element builder takes the model the frame built once instead of building one per dot, and
    /// `entity` asks the tabs' position instead of building a model to read its `visible`.
    #[test]
    fn the_bar_builds_its_model_once_and_the_model_holds_no_text() {
        const fn is_copy<T: Copy>() {}
        const { is_copy::<FootSpace>() };
        let source = include_str!("foot.rs");
        let production = &source[..source.find("#[cfg(test)]").unwrap()];
        assert!(
            !production.contains("fn model_space_id"),
            "one model per dot"
        );
        assert_eq!(
            production.matches("FootModel::of(").count(),
            1,
            "only `model()` builds one: not `entity`, not `dot_cell`"
        );
        let entity = squashed(
            "pub fn entity(",
            "/// The bar as the element `Parts` carries",
        );
        assert!(!entity.contains("FootModel::of("), "{entity}");
        assert!(entity.contains("FootModel::is_visible("), "{entity}");
        let cell = squashed("    fn dot_cell(", "    /// The popover over the row");
        assert!(!cell.contains("self.model("), "{cell}");
        assert!(!cell.contains("FootModel::of("), "{cell}");
        // The frame builds it once, and hands the dots its spaces.
        let render = squashed(
            "impl Render for Foot",
            "/// The size of the downloads and chevron icons",
        );
        assert_eq!(render.matches("self.model(cx)").count(), 1, "{render}");
        assert!(
            render.contains("self.dot_cell(i,*slot,&model.spaces,x,theme,cx)"),
            "{render}"
        );
    }

    // ---- the dots: sizes, room, windows ---------------------------------------------------------

    /// A dot is 6 points whichever is current (it is only brighter), and their centres are 12 apart; a
    /// slot is one pitch wide (its click target); the bar is 36 points high (the sidebar's seam,
    /// `sidebar::bottom`). P6 tuning ruling: the reference's five dots are all about 5.8 pt.
    #[test]
    fn a_dot_is_6_points_the_current_one_is_only_brighter_and_their_centres_are_12_apart() {
        assert_eq!((DOT, DOT_PITCH, BTN), (6., 12., 26.));
        let other = Slot::Dot {
            index: 0,
            current: false,
        };
        let current = Slot::Dot {
            index: 1,
            current: true,
        };
        // Every slot is a pitch: the current dot's neighbours are not further off than the rest.
        assert_eq!(other.width(), 12.);
        assert_eq!(current.width(), 12.);
        assert_eq!(Slot::More.width(), 12.);
        assert_eq!(dots_width(&[other, other]), 24.);
        assert_eq!(dots_width(&[other, current, other]), 3. * DOT_PITCH);
        assert_eq!(dots_width(&[]), 0.);
        // The dot fits its slot.
        const { assert!(DOT < DOT_PITCH) };
        // The view draws every dot at that one size: there is no second size for the current one.
        let cell = squashed("    fn dot_cell(", "    /// The popover over the row");
        assert!(cell.contains(".size(px(DOT))"), "{cell}");
        assert!(!cell.contains("DOT_CURRENT"), "{cell}");
        assert!(!cell.contains("ifcurrent{DOT"), "{cell}");
        // The centres: a pitch apart, in a row of five whichever is current.
        for at in 0..5 {
            let slots: Vec<Slot> = (0..5)
                .map(|index| Slot::Dot {
                    index,
                    current: index == at,
                })
                .collect();
            for i in 1..slots.len() {
                let gap =
                    slot_center_x(SIDEBAR_W, &slots, i) - slot_center_x(SIDEBAR_W, &slots, i - 1);
                assert!((gap - 12.).abs() < 0.001, "current {at}: {gap}");
            }
        }
        assert_eq!(FOOT_H, 36.);
    }

    /// The room: between the two buttons, a margin each side. 8 slots fit the narrowest sidebar
    /// (180), and 9 (the most) from 184 up, so the default (200) and every width above it hold the
    /// most.
    #[test]
    fn the_dots_width_maths_at_180_the_default_and_420() {
        assert_eq!(SIDEBAR_MIN, 180.);
        assert_eq!(dot_capacity(SIDEBAR_MIN), 8);
        assert_eq!(dot_capacity(183.), 8);
        assert_eq!(dot_capacity(184.), MAX_DOTS);
        assert_eq!(dot_capacity(SIDEBAR_W), MAX_DOTS);
        assert_eq!(dot_capacity(240.), MAX_DOTS);
        assert_eq!(dot_capacity(SIDEBAR_MAX), MAX_DOTS);
        // The edges: exactly enough for n slots, and a point short.
        let room = |n: usize| 2. * (PAD_X + BTN + DOTS_MARGIN) + dots_width_of(n);
        assert_eq!(dot_capacity(room(6)), 6);
        assert_eq!(dot_capacity(room(6) - 0.5), 5);
        assert_eq!(dot_capacity(room(9)), 9);
        assert_eq!(dot_capacity(room(9) + 500.), MAX_DOTS);
        // No number, nothing: one slot (the current space is always a dot).
        assert_eq!(dot_capacity(0.), 1);
        assert_eq!(dot_capacity(f32::NAN), 1);
        assert_eq!(dot_capacity(f32::NEG_INFINITY), 1);
        // A wider sidebar never holds fewer.
        let mut last = 0;
        for width in (0..=600).step_by(5) {
            let n = dot_capacity(f32::from(u16::try_from(width).unwrap()));
            assert!(n >= last, "{width}");
            last = n;
        }
    }

    /// One, nine and thirty-two spaces at 180, 200 (the default) and 420 points, the current one in the middle of
    /// the list (and at both ends for 32): what shows, exactly.
    #[test]
    fn one_nine_and_thirty_two_spaces_at_180_200_and_420() {
        let dot = |index: usize, current: bool| Slot::Dot { index, current };
        for width in [SIDEBAR_MIN, SIDEBAR_W, SIDEBAR_MAX] {
            // One space: its dot, bright.
            let one = FootModel::of(&state(1, 1, &[])).layout(width);
            assert_eq!(one.dots, [dot(0, true)], "{width}");
            assert!(one.downloads && one.chevron);
        }
        // Nine spaces: every dot at 200 and 420; at 180 eight slots hold them: the window around the
        // current space (the fifth) takes the first space and the five after it, and the
        // last one stays behind a "…".
        let nine = FootModel::of(&state(9, 5, &[]));
        for width in [SIDEBAR_W, SIDEBAR_MAX] {
            let want: Vec<Slot> = (0..9).map(|i| dot(i, i == 4)).collect();
            assert_eq!(nine.layout(width).dots, want, "{width}");
        }
        assert_eq!(
            nine.layout(SIDEBAR_MIN).dots,
            [
                dot(0, false),
                dot(1, false),
                dot(2, false),
                dot(3, false),
                dot(4, true),
                dot(5, false),
                Slot::More,
                dot(8, false)
            ]
        );
        // Thirty-two: nine slots at 200 and 420, eight at 180.
        let at = |current: u64, width: f32| FootModel::of(&state(32, current, &[])).layout(width);
        assert_eq!(
            at(16, SIDEBAR_W).dots,
            [
                dot(0, false),
                Slot::More,
                dot(13, false),
                dot(14, false),
                dot(15, true),
                dot(16, false),
                dot(17, false),
                Slot::More,
                dot(31, false)
            ]
        );
        assert_eq!(at(16, SIDEBAR_MAX).dots, at(16, SIDEBAR_W).dots);
        assert_eq!(
            at(16, SIDEBAR_MIN).dots,
            [
                dot(0, false),
                Slot::More,
                dot(13, false),
                dot(14, false),
                dot(15, true),
                dot(16, false),
                Slot::More,
                dot(31, false)
            ]
        );
        // At the first space: no gap before it; at the last: none after.
        assert_eq!(
            at(1, SIDEBAR_W).dots,
            [
                dot(0, true),
                dot(1, false),
                dot(2, false),
                dot(3, false),
                dot(4, false),
                dot(5, false),
                dot(6, false),
                Slot::More,
                dot(31, false)
            ]
        );
        assert_eq!(
            at(32, SIDEBAR_W).dots,
            [
                dot(0, false),
                Slot::More,
                dot(25, false),
                dot(26, false),
                dot(27, false),
                dot(28, false),
                dot(29, false),
                dot(30, false),
                dot(31, true)
            ]
        );
    }

    /// Whatever the width, the number of spaces and the current one: the current space is a dot (the
    /// only bright one), the first and last stay when anything is left out, the dots are in order,
    /// a "…" stands exactly where two or more spaces were left out (once per gap), the row
    /// never holds more than the room, and never more than nine.
    #[test]
    fn the_current_space_is_always_a_dot_and_the_windows_are_sound_at_every_width() {
        for n in 1..=40_u64 {
            let currents: Vec<u64> = if n <= 12 {
                (1..=n).collect()
            } else {
                vec![1, 2, 3, n / 2, n - 2, n - 1, n]
            };
            for current in currents {
                let model = FootModel::of(&state(n, current, &[]));
                let want_current = usize::try_from(current).unwrap() - 1;
                for width in (180..=420).step_by(7) {
                    let width = f32::from(u16::try_from(width).unwrap());
                    let slots = model.layout(width).dots;
                    let ctx = format!("n {n} current {current} width {width}: {slots:?}");
                    let indices = dot_indices(&slots);
                    assert!(indices.windows(2).all(|w| w[0] < w[1]), "order {ctx}");
                    // The current space is a dot, and the only one drawn current.
                    assert!(indices.contains(&want_current), "{ctx}");
                    let bright: Vec<usize> = slots
                        .iter()
                        .filter_map(|s| match s {
                            Slot::Dot {
                                index,
                                current: true,
                            } => Some(*index),
                            _ => None,
                        })
                        .collect();
                    assert_eq!(bright, [want_current], "{ctx}");
                    // At most nine, at most what the width holds (or all, when they all fit).
                    let cap = dot_capacity(width);
                    assert!(slots.len() <= cap.max(MIN_CAPACITY).max(1), "{ctx}");
                    assert!(slots.len() <= MAX_DOTS, "{ctx}");
                    assert!(dots_width(&slots) <= dots_room(width) + 0.001, "{ctx}");
                    let usize_n = usize::try_from(n).unwrap();
                    if usize_n <= cap {
                        // Everything fits: a dot each and no "…".
                        assert_eq!(indices, (0..usize_n).collect::<Vec<_>>(), "{ctx}");
                        assert!(!slots.contains(&Slot::More), "{ctx}");
                    } else {
                        // Something was left out: the first and the last are there, and the window
                        // takes all the room there is (no slot is wasted).
                        assert_eq!(indices.first(), Some(&0), "{ctx}");
                        assert_eq!(indices.last(), Some(&(usize_n - 1)), "{ctx}");
                        assert_eq!(slots.len(), cap, "room left unused: {ctx}");
                    }
                    // A "…" sits between two dots that are not neighbours, and two dots that are
                    // not neighbours have a "…" between them.
                    for (at, pair) in slots.windows(2).enumerate() {
                        match (pair[0], pair[1]) {
                            (Slot::Dot { index: a, .. }, Slot::Dot { index: b, .. }) => {
                                assert_eq!(b, a + 1, "a gap without a … at {at}: {ctx}");
                            }
                            (Slot::More, Slot::More) => panic!("two … in a row: {ctx}"),
                            _ => {}
                        }
                    }
                    for (at, slot) in slots.iter().enumerate() {
                        if *slot == Slot::More {
                            let before = at.checked_sub(1).and_then(|i| slots.get(i));
                            let after = slots.get(at + 1);
                            let (
                                Some(Slot::Dot { index: a, .. }),
                                Some(Slot::Dot { index: b, .. }),
                            ) = (before, after)
                            else {
                                panic!("a … that is not between two dots: {ctx}");
                            };
                            // At least two spaces behind it: for one, its dot takes the room the "…" would.
                            assert!(*b >= a + 3, "a … for fewer than two spaces: {ctx}");
                        }
                    }
                }
            }
        }
    }

    /// The dots are centred between the buttons: what is left of the room is the same on both
    /// sides, and a popover hangs from the middle of its slot.
    #[test]
    fn the_dots_are_centred_between_the_buttons_and_a_menu_hangs_from_its_dot() {
        for width in [SIDEBAR_MIN, SIDEBAR_W, SIDEBAR_MAX] {
            for n in [1_u64, 3, 9, 32] {
                let slots = FootModel::of(&state(n, 1, &[])).layout(width).dots;
                let left = dots_left(width, &slots) - (PAD_X + BTN);
                let right = (width - PAD_X - BTN) - (dots_left(width, &slots) + dots_width(&slots));
                assert!(
                    (left - right).abs() < 0.001,
                    "{n} at {width}: {left} {right}"
                );
                assert!(left >= 0., "{n} at {width}");
                // The middles are in order and a slot apart.
                let mut last = f32::MIN;
                for i in 0..slots.len() {
                    let x = slot_center_x(width, &slots, i);
                    assert!(x > last, "{n} at {width}: slot {i}");
                    assert!(
                        x >= PAD_X + BTN && x <= width - PAD_X - BTN,
                        "inside the room: {x}"
                    );
                    last = x;
                }
            }
        }
        // One dot in the default width: the middle of the sidebar.
        let one = FootModel::of(&state(1, 1, &[])).layout(SIDEBAR_W).dots;
        assert!((slot_center_x(SIDEBAR_W, &one, 0) - SIDEBAR_W / 2.).abs() < 0.001);
        // The chevron is the right button's middle.
        assert_eq!(chevron_center_x(SIDEBAR_W), SIDEBAR_W - PAD_X - 13.);
        assert_eq!(chevron_center_x(f32::NAN), -(PAD_X + BTN / 2.));
    }

    /// The current dot is the brightest, the others dim, and the one under the pointer between.
    #[test]
    fn the_current_dot_is_bright_the_others_dim_and_the_hovered_one_between() {
        for dark in [false, true] {
            let (bright, dim, hover) = dot_colours(Theme::new(dark));
            assert!(
                bright.a > hover.a && hover.a > dim.a && dim.a > 0.,
                "dark {dark}"
            );
            assert_eq!((dim.a, hover.a), (dot_dim(dark), DOT_HOVER));
            // Dim, yet at most 60 % of the ink: the current one is still plainly the one.
            assert!(dim.a <= 0.6, "dark {dark}: {}", dim.a);
        }
        assert!(
            dot_dim(false) > dot_dim(true),
            "a light sidebar needs more ink"
        );
    }

    /// P6 review L1: a dim dot is the only per-space control left on screen, so it is at least 3:1
    /// against the sidebar it lies on (WCAG 1.4.11): over both stops of all eight accents in both
    /// appearances (it was 2.4:1 light, and under 3:1 dark since the tuning dimmed it to 30 %). The
    /// hovered dot and the current one are clearer still, in that order.
    #[test]
    fn the_dim_dots_are_at_least_3_to_1_on_every_accents_sidebar() {
        use crate::ui::theme::{
            frame_colours,
            measure::{contrast, over},
        };
        for dark in [false, true] {
            let (bright, dim, hover) = dot_colours(Theme::new(dark));
            for accent in 0..=7 {
                let frame = frame_colours(accent, dark);
                for ground in [frame.sidebar_top, frame.sidebar_bottom] {
                    let on = |dot: Hsla| contrast(over(dot, ground), ground);
                    assert!(
                        on(dim) >= 3.,
                        "accent {accent}, dark {dark}: a dim dot is {:.2}:1",
                        on(dim)
                    );
                    assert!(on(hover) > on(dim), "accent {accent}, dark {dark}");
                    assert!(on(bright) > on(hover), "accent {accent}, dark {dark}");
                }
            }
        }
    }

    // ---- the buttons ----------------------------------------------------------------------------

    /// The downloads button runs what the Show Downloads menu item runs, and the engine takes it
    /// from the window.
    #[test]
    fn the_downloads_button_runs_the_show_downloads_command() {
        let command = downloads_command();
        assert_eq!(command.id, "page.open");
        assert_eq!(command.params, json!({ "page": "downloads" }));
        let registry = emblem_engine::Registry::build(emblem_engine::cmds::all()).unwrap();
        let spec = registry.get(command.id).expect("page.open is registered");
        assert!(spec.surfaces().contains(emblem_engine::Surface::Ui));
        assert!(spec.check_params(&command.params).is_ok());
    }

    #[test]
    fn the_settings_button_runs_the_settings_command() {
        let command = settings_command();
        assert_eq!(command.id, "page.open");
        assert_eq!(command.params, json!({ "page": "settings" }));
        let registry = emblem_engine::Registry::build(emblem_engine::cmds::all()).unwrap();
        let spec = registry.get(command.id).expect("page.open is registered");
        assert!(spec.surfaces().contains(emblem_engine::Surface::Ui));
        assert!(spec.check_params(&command.params).is_ok());
    }

    /// B-05 (and D-05, retired): the Settings gear sits beside Downloads on both OSes, reserves
    /// `SETTINGS_GEAR_EXTRA`, reduces the dot region cleanly, and shifts the dots' x without
    /// overlapping the buttons.
    #[test]
    fn the_foot_gear_reserves_space_and_shifts_dots_cleanly() {
        let mut st = BrowserState::default();
        st.settings.flags.spaces = true;
        let spaces: Vec<emblem_domain::Space> = (1..=9)
            .map(|i| emblem_domain::Space {
                id: SpaceId::from_raw(i),
                name: format!("S{i}"),
                icon: "\u{1f3e0}".to_owned(),
                shares_sign_ins: true,
                accent: 0,
            })
            .collect();
        st.spaces = emblem_domain::Spaces::from_parts(spaces, SpaceId::from_raw(1));
        let model = FootModel::of(&st);

        // Without the gear (what the Mac's bar was) the row would hold more dots.
        let no_gear = model.layout(200.);
        let bar = model.bar_layout(200.);
        assert!(bar.downloads && bar.settings && bar.chevron);
        assert_eq!(bar.extra_left, SETTINGS_GEAR_EXTRA);
        // With 9 spaces at 200 pt the gear leaves room for fewer dots.
        assert!(bar.dots.len() < no_gear.dots.len());
        // Dots remain centred strictly inside the region between Downloads+Gear and Chevron.
        let x0 = bar.dot_center_x(0);
        assert!(x0 > slot_center_x(200., &no_gear.dots, 0));
        assert!(x0 < chevron_center_x(200.));

        // Hidden bar (Tabs on Top): neither Downloads nor Settings gear shows.
        let mut top = st;
        top.settings.tabs_position = TabsPosition::Top;
        let hidden = FootModel::of(&top).bar_layout(200.);
        assert!(!hidden.downloads && !hidden.settings && !hidden.chevron);
    }

    /// The chip's press: nothing right after the press that closed its menu (a second press only
    /// closes), nothing with the flag off, a notice with no sidebar drawn (which one depends on why:
    /// P6 review L5), else the menu.
    #[test]
    fn the_chip_opens_its_menu_only_where_there_is_a_sidebar_to_draw_it() {
        use ChipNeeds::{Folded, Squeezed};
        // (spaces on, sidebar drawn, folded by the person, the press that just closed it)
        assert_eq!(chip_route(true, true, false, false), ChipRoute::Open);
        assert_eq!(chip_route(true, true, true, false), ChipRoute::Open);
        assert_eq!(
            chip_route(true, false, true, false),
            ChipRoute::Notice(Folded)
        );
        assert_eq!(
            chip_route(true, false, false, false),
            ChipRoute::Notice(Squeezed)
        );
        for folded in [false, true] {
            assert_eq!(chip_route(false, true, folded, false), ChipRoute::Nothing);
            assert_eq!(chip_route(false, false, folded, false), ChipRoute::Nothing);
            assert_eq!(chip_route(true, true, folded, true), ChipRoute::Nothing);
            assert_eq!(chip_route(true, false, folded, true), ChipRoute::Nothing);
        }
    }

    /// P6 review L5: the notice says the true thing for its case. A folded sidebar comes back with
    /// ⌘S; a window too narrow for it does not (⌘S does nothing there), so that notice says to make
    /// the window wider and never names the key. The chip reads the person's fold from the state.
    #[test]
    fn the_chips_notice_is_per_case_and_never_offers_a_key_that_does_nothing() {
        let folded_mac = ChipNeeds::Folded.text_for(false);
        assert!(
            folded_mac.contains('\u{2318}') && folded_mac.contains("sidebar"),
            "{folded_mac}"
        );
        assert_eq!(folded_mac, CHIP_NEEDS_SIDEBAR);
        let folded_win = ChipNeeds::Folded.text_for(true);
        assert!(
            folded_win.contains("Ctrl+S")
                && folded_win.contains("sidebar")
                && !folded_win.contains('\u{2318}'),
            "{folded_win}"
        );
        assert_eq!(
            ChipNeeds::Folded.text(),
            ChipNeeds::Folded.text_for(crate::ui::os_copy::IS_WINDOWS)
        );
        let squeezed = ChipNeeds::Squeezed.text();
        assert!(
            squeezed.contains("narrow") && squeezed.contains("wider"),
            "{squeezed}"
        );
        assert!(
            !squeezed.contains('\u{2318}') && !squeezed.contains("Ctrl+S"),
            "{squeezed}"
        );
        assert_ne!(folded_mac, squeezed);
        assert_ne!(folded_win, squeezed);
        // The decision reads the person's fold, and the notice shown is the route's own.
        let source = include_str!("foot.rs");
        let production = &source[..source.find("#[cfg(test)]").unwrap()];
        let open = &production[production.find("    fn open_chip_menu(").unwrap()..];
        let open = &open[..open.find("    /// Opens `card` where the popover").unwrap()];
        assert!(open.contains("sidebar_folded"), "{open}");
        assert!(open.contains("ChipRoute::Notice(needs)"), "{open}");
        assert!(open.contains("needs.text()"), "{open}");
    }

    /// Source: what the brief removed is gone (the profile badge, the emoji buttons, the `+`), and
    /// what it asked for is wired: the dots enter on a left press and open the menu on a right one,
    /// the chevron and the "…" open the space menu, the downloads button runs its command, the
    /// flag going off ends an open popover, and the chip's menu is an anchored element at the chip.
    #[test]
    fn the_source_has_the_dots_the_chevron_and_the_downloads_button_and_no_badge_or_emoji() {
        let source = include_str!("foot.rs");
        let production = &source[..source.find("#[cfg(test)]").unwrap()];
        for gone in [
            "fn badge(",
            "foot-badge",
            "foot-plus",
            "foot-space",
            "BADGE_D",
        ] {
            assert!(!production.contains(gone), "`{gone}` is still in the bar");
        }
        assert!(production.contains("Icon::Download"));
        assert!(production.contains("Icon::ChevronDown"));
        assert!(production.contains("this.pressed_downloads(window, cx)"));
        assert!(production.contains("this.pressed_dot(id, window, cx)"));
        assert!(production.contains("this.context(id, x, window, cx)"));
        assert!(production.contains("MouseButton::Right"));
        assert!(production.contains("this.pressed_menu(Anchor::Chevron, x, window, cx)"));
        assert!(production.contains("this.pressed_menu(Anchor::More, x, window, cx)"));
        // The dot runs `space.enter` through `space_forms::enter`, through `run` (`Browser::ui`).
        let dot = &production[production.find("    fn pressed_dot(").unwrap()..];
        let dot = &dot[..dot.find("    /// A left press on the chevron").unwrap()];
        assert!(dot.contains("space_forms::enter(space)"), "{dot}");
        assert!(dot.contains("self.run("), "{dot}");
        // The flag going off ends a popover that is open.
        let changed = &production[production.find("    fn state_changed(").unwrap()..];
        let changed = &changed[..changed.find("    /// The bar is being dropped").unwrap()];
        assert!(changed.contains("flags.spaces"), "{changed}");
        assert!(changed.contains("Ended::Answered"), "{changed}");
        // The chip's menu hangs from the chip and is drawn on top of everything.
        let popover = &production[production.find("    fn popover(&self").unwrap()..];
        assert!(popover.contains("deferred("), "{popover}");
        assert!(
            popover.contains(".attach(at, Corner::BottomLeft)"),
            "{popover}"
        );
        // The public entry for the new-tab page runs under the guard.
        let open = &production[production.find("pub fn open_profile_menu(").unwrap()..];
        let open = &open[..open.find("impl Foot {").unwrap()];
        assert!(
            open.contains("window: &mut Window, cx: &mut App, anchor: Bounds<Pixels>"),
            "{open}"
        );
        assert!(open.contains("trampoline::guard("), "{open}");
    }

    // ---- P5 review M1, L2, L7: the hand-off of the keyboard -------------------------------------

    fn pid(s: &str) -> ProfileId {
        ProfileId::parse(s).unwrap()
    }

    /// Opens a session in Personal and ends it `how`, as the view does.
    fn end(how: Ended) -> (Session, Vec<Say>) {
        let mut session = Session::default();
        assert_eq!(session.took(&ProfileId::personal()), Say::Opened);
        assert!(session.is_open());
        let says = session.ended(how);
        (session, says)
    }

    /// EVERY way a popover ends tells the window it is gone, and the page gets the keyboard back
    /// unless something else has it: the person's answer, a command, an outside press, the keyboard
    /// leaving (the sidebar folding), a profile switch, the foot being dropped.
    #[test]
    fn every_end_of_a_popover_lets_go_of_the_peek_and_hands_the_page_the_keyboard() {
        use Say::{Closed, FocusPage};
        // Esc, Cancel, a row, a card's answer that was refused for being stale; a profile switch
        // under it; the foot dropped in the main window: the page gets the keyboard now.
        let (_, says) = end(Ended::Answered);
        assert_eq!(says, [Closed, FocusPage]);
        // The keyboard left and nothing has it (⌘S folded the sidebar, an app deactivation that was
        // not ignored): the page gets it.
        let (_, says) = end(Ended::KeyboardLeft { elsewhere: false });
        assert_eq!(says, [Closed, FocusPage]);
        // The keyboard left to the address field, or to a page that was clicked: not taken from it.
        let (_, says) = end(Ended::KeyboardLeft { elsewhere: true });
        assert_eq!(says, [Closed]);
        // A press outside, or a command: closed now, the page's share decided at the end of the turn.
        let (mut session, says) = end(Ended::Later);
        assert_eq!(says, [Closed]);
        assert_eq!(session.settled(false), Some(FocusPage));
        // ...once.
        assert_eq!(session.settled(false), None);
        // ...and not when the press (or the command) gave the keyboard to something else.
        let (mut session, _) = end(Ended::Later);
        assert_eq!(session.settled(true), None);
        // ...nor when a new popover opened meanwhile (it has the keyboard).
        let (mut session, _) = end(Ended::Later);
        session.took(&ProfileId::personal());
        assert_eq!(session.settled(false), None);
        assert!(session.is_open());
    }

    #[test]
    fn an_end_that_comes_twice_or_with_nothing_open_says_nothing() {
        let (mut session, says) = end(Ended::Answered);
        assert_eq!(says.len(), 2);
        for how in [
            Ended::Answered,
            Ended::Later,
            Ended::KeyboardLeft { elsewhere: false },
        ] {
            assert_eq!(session.ended(how), [], "{how:?}");
        }
        // A settle with no end before it is nothing either.
        assert_eq!(Session::default().settled(false), None);
        assert!(!Session::default().is_open());
        assert_eq!(Session::default().ended(Ended::Answered), []);
    }

    /// L7: a popover opened in a profile ends when another is current, and not otherwise, and not
    /// when none is open.
    #[test]
    fn a_popover_is_about_the_profile_it_opened_in() {
        let mut session = Session::default();
        assert!(!session.profile_changed(&pid("p2")), "nothing open");
        session.took(&ProfileId::personal());
        assert!(!session.profile_changed(&ProfileId::personal()));
        assert!(session.profile_changed(&pid("p2")));
        // A card opened from a menu replaces it, in whatever profile is current by then.
        session.took(&pid("p2"));
        assert!(!session.profile_changed(&pid("p2")));
        assert!(session.profile_changed(&ProfileId::personal()));
        session.ended(Ended::Answered);
        assert!(!session.profile_changed(&ProfileId::personal()), "closed");
    }

    /// M1: an app switch is not an answer (the typed name survives it); a click into another window
    /// of the app, or any key window, is.
    #[test]
    fn leaving_for_another_app_is_not_an_answer() {
        // (this window active, another window active) -> away
        assert!(
            app_is_away(false, false),
            "⌘Tab: no window of the app is key"
        );
        assert!(
            !app_is_away(true, false),
            "the window is key: the keyboard really moved"
        );
        assert!(
            !app_is_away(false, true),
            "the main window took it from the panel"
        );
        assert!(!app_is_away(true, true));
    }

    #[test]
    fn the_foot_says_what_the_window_hears() {
        assert_eq!(
            event_for(Say::Opened, false),
            BrowserEvent::FootOpened { panel: false }
        );
        assert_eq!(
            event_for(Say::Opened, true),
            BrowserEvent::FootOpened { panel: true }
        );
        assert_eq!(
            event_for(Say::Closed, true),
            BrowserEvent::FootClosed { panel: true }
        );
        assert_eq!(event_for(Say::FocusPage, true), BrowserEvent::FocusPage);
    }

    /// Source: the view ends a popover in ONE place (`Foot::end`: the only `pop.close()`), every
    /// path reaches it with its `Ended`, and none says `FocusPage` or `FootClosed` by itself.
    #[test]
    fn the_source_ends_every_popover_through_one_function() {
        let source = include_str!("foot.rs");
        let production = &source[..source.find("#[cfg(test)]").unwrap()];
        assert_eq!(
            production.matches("self.pop.close()").count(),
            1,
            "a second place closes the popover"
        );
        let end = &production[production.find("    fn end(&mut self").unwrap()..];
        let end = &end[..end
            .find("    /// The popover ended by the person's own answer")
            .unwrap()];
        assert!(end.contains("self.pop.close()"), "{end}");
        assert!(end.contains("self.session.ended(how)"), "{end}");
        // Each path, with the `Ended` it passes.
        let body = |name: &str, next: &str| {
            let from = production.find(name).unwrap_or_else(|| panic!("{name}"));
            let rest = &production[from..];
            &rest[..rest.find(next).unwrap_or(rest.len())]
        };
        assert!(body("    fn finish(", "    fn end_later").contains("Ended::Answered"));
        assert!(body("    fn end_later(", "    fn settle").contains("Ended::Later"));
        let left = body("    fn focus_left(", "    fn state_changed");
        assert!(left.contains("app_is_away("), "{left}");
        assert!(left.contains("Ended::KeyboardLeft { elsewhere }"), "{left}");
        let changed = body("    fn state_changed(", "    fn released");
        assert!(changed.contains("profile_changed("), "{changed}");
        assert!(changed.contains("Ended::Answered"), "{changed}");
        let released = body("    fn released(", "    fn window_activation");
        assert!(released.contains("Ended::Answered"), "{released}");
        assert!(released.contains("self.session.ended(how)"), "{released}");
        // The hooks that call them.
        assert!(production.contains("cx.on_release("));
        assert!(production.contains("cx.observe(&browser"));
        assert!(production.contains("cx.on_focus_out("));
        // Only `say` sends an event for the foot's own words; nobody tells the page by hand.
        assert!(
            !production.contains("BrowserEvent::FocusPage)"),
            "a hand-made FocusPage"
        );
        assert_eq!(production.matches("event_for(").count(), 3);
    }
    /// P5 review M2: a card's command runs with the card still open, and only an ANSWER closes it;
    /// a refusal (the 33rd space, a profile while a private tab is open) leaves the card and its
    /// text, and the notice bar says why. Source-level: GPUI has no window in a unit test.
    #[test]
    fn a_refused_card_command_keeps_the_card_open_with_its_text() {
        let source = include_str!("foot.rs");
        let production = &source[..source.find("#[cfg(test)]").unwrap()];
        let on_card = &production[production.find("    fn on_card(").unwrap()..];
        let on_card = &on_card[..on_card
            .find("    /// Is the open card still about")
            .unwrap()];
        let run_at = on_card.find("if self.run(command, window, cx) {").unwrap();
        let close_at = on_card.find("self.end_later(window, cx);").unwrap();
        let refused_at = on_card.find("card.refused(window, cx)").unwrap();
        assert!(
            run_at < close_at,
            "the card closes after the command ran: {on_card}"
        );
        assert!(
            close_at < refused_at,
            "the refusal is the else of the answer: {on_card}"
        );
        assert!(
            on_card[close_at..refused_at].contains("} else if"),
            "{on_card}"
        );
        // `run` says whether the engine answered: `Browser::ui` gives `None` for a refusal.
        let run = &production[production.find("    fn run(&self").unwrap()..];
        let run = &run[..run.find("    /// A row of the menu was chosen").unwrap()];
        assert!(run.contains(".is_some()"), "{run}");
        // The menu's own rows close first and run after (nothing typed to keep).
        let act = &production[production.find("    fn act(&mut self").unwrap()..];
        let act = &act[..act.find("    // ---- presses").unwrap()];
        assert!(act.contains("self.finish(cx);"), "{act}");
    }

    /// The text of a function of `Foot` (from its `fn` line to the next item), with its whitespace
    /// gone, so that `cargo fmt` cannot make an assertion fail: the source of the production half only.
    fn squashed(name: &str, next: &str) -> String {
        let source = include_str!("foot.rs");
        let production = &source[..source.find("#[cfg(test)]").unwrap()];
        let from = production
            .find(name)
            .unwrap_or_else(|| panic!("`{name}` is not in foot.rs"));
        let rest = &production[from..];
        let body = &rest[..rest.find(next).unwrap_or(rest.len())];
        body.split_whitespace().collect()
    }

    /// P6 review M2, rule 1 (P5: "the subject is re-checked by id AND name"): `space_forms::card_is_current`
    /// and `action_is_current` are tested as pure functions, but only the calls make them count. A card's
    /// answer for a space that has gone, or whose id another space has taken, closes the card and runs
    /// NOTHING (`on_card`: the check comes before `run`), a menu row for what has gone runs nothing
    /// (`act`: before the match), and the check is about what the card was opened about (`self.about`)
    /// and the state as it is now. Source-level: GPUI has no window in a unit test.
    #[test]
    fn a_card_and_a_row_are_checked_against_the_state_before_anything_runs() {
        let on_card = squashed("    fn on_card(", "    /// Is the open card still about");
        let check = on_card
            .find("if!self.card_is_current(cx){self.finish(cx);return;}")
            .expect("on_card must refuse a stale card and close it");
        let run = on_card.find("self.run(command,window,cx)").unwrap();
        assert!(
            check < run,
            "the check comes before the command runs: {on_card}"
        );
        // The check is the pure one, given what the card was opened about and the state now.
        let is_current = squashed(
            "    fn card_is_current(",
            "    /// Runs `command` as a press",
        );
        assert!(
            is_current.contains(
                "space_forms::card_is_current(card,&self.about,self.browser.read(cx).state())"
            ),
            "{is_current}"
        );
        assert!(
            is_current.contains("_=>false"),
            "a menu is not a card: {is_current}"
        );
        // The menu's rows: the same, before the row's card opens or its command runs.
        let act = squashed("    fn act(&mut self", "    // ---- presses");
        let check = act
            .find("if!action_is_current(&action,self.browser.read(cx).state()){self.finish(cx);return;}")
            .expect("act must refuse a row for what has gone and close the menu");
        let go = act
            .find("matchaction")
            .or_else(|| act.find("match&action"))
            .unwrap();
        assert!(check < go, "{act}");
        assert!(act.contains("self.run(&command,window,cx)"), "{act}");
    }

    /// P6 review M2, rule 2 (P5: "ONE `Foot::end` on every path"): Esc on a menu is `Outcome::Closed`, and
    /// only the arm that calls `finish` tells the window (`FootClosed`: the peek stays held out
    /// otherwise) and hands the page the keyboard back (`FocusPage`); a picked row goes to `act`.
    #[test]
    fn escape_on_a_menu_ends_it_through_foot_end() {
        let key_down = squashed(
            "    fn key_down(",
            "    /// The tallest the open popover may be",
        );
        let closed = key_down
            .find("Outcome::Closed=>")
            .expect("key_down must handle Outcome::Closed");
        let after = &key_down[closed + "Outcome::Closed=>".len()..];
        let arm = &after[..after.find("Outcome::Picked").unwrap()];
        assert_eq!(
            arm, "self.finish(cx),",
            "Esc must end the popover: {key_down}"
        );
        assert!(key_down.contains("Outcome::Picked(action)=>self.act(action,window,cx)"));
        // `finish` is `end(Ended::Answered)`: the window hears Closed and the page FocusPage.
        let finish = squashed(
            "    fn finish(",
            "    /// The popover ended by a press outside",
        );
        assert!(finish.contains("self.end(Ended::Answered,cx)"), "{finish}");
    }

    /// P6 review M2, rule 3 (P5: an outside press closes the popover, hands the keyboard back at the end
    /// of the turn, and does not reopen on the button it lands on): `pressed_outside` remembers what it
    /// hung from and ends LATER (a click on the address field must be able to keep the keyboard), the
    /// buttons that open a menu look at it first, `settle` forgets it at the end of the turn, and the
    /// panel's own `on_mouse_down_out` is what calls `pressed_outside`.
    #[test]
    fn an_outside_press_closes_for_good_and_does_not_reopen_on_its_own_button() {
        let outside = squashed("    fn pressed_outside(", "    fn key_down(");
        assert!(
            outside.contains("self.closed_by_press=self.anchor.map(|(anchor,_)|anchor);"),
            "{outside}"
        );
        assert!(outside.contains("self.end_later(window,cx);"), "{outside}");
        assert!(
            !outside.contains("self.finish("),
            "it must not hand the page the keyboard now"
        );
        let remembered = outside.find("closed_by_press=").unwrap();
        assert!(
            remembered < outside.find("self.end_later(").unwrap(),
            "{outside}"
        );
        // A button that opens a menu: not when this very press has just closed it.
        let menu = squashed("    fn pressed_menu(", "    /// A right press on a dot");
        let guard = menu
            .find("ifself.closed_by_press==Some(anchor){return;}")
            .expect("a second press on the chevron or a … must only close");
        assert!(guard < menu.find("self.open_menu(").unwrap(), "{menu}");
        // The chip's does the same (it is a `Anchor::Chip` and has its own route).
        let chip = squashed(
            "    fn open_chip_menu(",
            "    /// Opens `card` where the popover",
        );
        assert!(chip.contains("closed_by_press"), "{chip}");
        // The end of the turn forgets it, so the next press opens again.
        let settle = squashed("    fn settle(", "    /// Says `say` to the window");
        assert!(settle.contains("self.closed_by_press=None;"), "{settle}");
        // And the panel hears the outside press through its own hook.
        let popover = squashed(
            "    fn popover(&self",
            "/// The gap between the chip and the menu",
        );
        assert!(
            popover.contains(".on_mouse_down_out(cx.listener(guarded("),
            "{popover}"
        );
        assert!(
            popover.contains("this.pressed_outside(window,cx)"),
            "{popover}"
        );
    }

    /// P6 review L2: opening a menu sets its scroll offset from the pure `opening_offset` (the checked
    /// row in view), with the anchor set first (the chip's menu hangs lower and so has a different
    /// room), on a fresh handle (the last menu's offset is not the next's), and before the rows are
    /// handed on. It sets the offset directly: GPUI's `scroll_to_item` does nothing on the frame the
    /// area first appears (found in the real app: the 20-space menu opened at the top).
    #[test]
    fn a_menu_opens_scrolled_to_the_current_space() {
        let open = squashed("    fn open_menu(", "    fn open_card(");
        let anchor = open.find("self.anchor=Some((anchor,x));").expect("anchor");
        let offset = open
            .find("popover::opening_offset(&rows,self.menu_max_h(window))")
            .expect("the menu asks where to open");
        assert!(anchor < offset, "the room depends on the anchor: {open}");
        assert!(
            open.contains("self.menu_scroll.set_offset(point(px(0.),px(-offset)));"),
            "{open}"
        );
        let fresh = open.find("self.menu_scroll=ScrollHandle::new();").unwrap();
        assert!(fresh < offset, "{open}");
        assert!(
            offset < open.find("self.pop.open_menu(x,rows);").unwrap(),
            "{open}"
        );
        assert!(
            !open.contains("scroll_to_item"),
            "it is spent on the first frame: {open}"
        );
    }

    /// P6 review L13: the dots' maths is checked against the row the view really draws, not against
    /// its own constants. The row is `PAD_X` of padding, a `BTN` button, a `flex_1` middle that
    /// centres the dots, a `BTN` button, `PAD_X` of padding (source: `Foot::render` and `button`),
    /// so the middle is `width - 2 (PAD_X + BTN)` wide; the dots the model plans fit it, with the
    /// margin, at every width, number of spaces and current space, and the row clips what overflows
    /// (changing `PAD_X` to 20 would clip the ninth dot at 200: this fails first).
    #[test]
    fn the_row_the_view_draws_holds_the_dots_it_plans() {
        let render = squashed(
            "impl Render for Foot",
            "/// The size of the downloads and chevron icons",
        );
        assert!(render.contains(".px(px(PAD_X))"), "{render}");
        assert!(render.contains(".overflow_hidden()"), "{render}");
        let button = squashed("    fn button(", "    /// One slot of the dots row");
        assert!(button.contains(".size(px(BTN))"), "{button}");
        // downloads button, then the middle (flex_1, centred, clipped), then the chevron.
        let at = |m: &str| render.find(m).unwrap_or_else(|| panic!("`{m}`"));
        assert!(at(".children(downloads)") < at(".flex_1()"), "{render}");
        assert!(at(".flex_1()") < at(".justify_center()"), "{render}");
        assert!(at(".children(dots)") < at(".children(chevron)"), "{render}");
        assert!(render.contains(".w_full()"), "{render}");
        // Each dot's cell is its slot's width and a button's height.
        let cell = squashed("    fn dot_cell(", "    /// The popover over the row");
        assert!(
            cell.contains(".w(px(slot.width()))") && cell.contains(".h(px(BTN))"),
            "{cell}"
        );
        // The row the view draws: padding, button, the middle, button, padding.
        let middle = |width: f32| width - 2. * PAD_X - 2. * BTN;
        assert_eq!(dots_room(180.), middle(180.) - 2. * DOTS_MARGIN);
        for width in (180..=420).step_by(3) {
            let width = f32::from(u16::try_from(width).unwrap());
            for n in [1_u64, 2, 5, 9, 10, 17, 32] {
                for current in [1, n.div_ceil(2), n] {
                    let slots = FootModel::of(&state(n, current, &[])).layout(width).dots;
                    let total = dots_width(&slots);
                    assert!(
                        total <= middle(width) - 2. * DOTS_MARGIN + 0.001,
                        "{n}@{width}: {total}"
                    );
                    // Centred in the middle, so the first slot's left edge is where flex puts it.
                    let left = PAD_X + BTN + (middle(width) - total) / 2.;
                    assert!(
                        (dots_left(width, &slots) - left).abs() < 0.001,
                        "{n}@{width}"
                    );
                }
            }
        }
    }
}
