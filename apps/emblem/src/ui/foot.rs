//! The foot of the sidebar (P5): under the "New tab" row, one row of icon buttons, as in Zen, Arc,
//! Dia and Search: `[profile badge, only with two or more profiles] [one emoji button per space,
//! the current one on a rounded wash] [… when they do not all fit] [+]`.
//!
//! - A click on a space enters it (`space.enter`); a right click opens its menu (`space_forms`);
//!   `+` opens the New Space card; the badge opens the profile menu; "…" lists the spaces that did
//!   not fit. Every answer is an engine command run through `tab_row::run`, which calls
//!   `Browser::ui`: the path a menu item takes. The foot never touches state.
//! - The menus and cards are a `Popover` (`popover`) drawn inside the foot's own element tree, above
//!   the row: part of the sidebar, so it works in the peek's panel too, and no native overlay is
//!   needed. It closes on an outside click (`on_mouse_down_out`), on Esc, and when the keyboard
//!   leaves it (a click on a page takes it: `on_focus_out`). When it closes by the person's own
//!   answer (Esc, Cancel, a command) the page gets the keyboard back (`BrowserEvent::FocusPage`,
//!   the same path the window takes for a find bar or a dialog); after an outside click it gets
//!   it back too, unless that click gave the keyboard to something else (the address field).
//! - **The keyboard** (P5 review H1): GPUI focus is the popover's own, but a GPUI entry in front
//!   of a page also needs AppKit's first responder moved, and the foot cannot do that (the window
//!   owns the native view). So a popover that opens says so (`BrowserEvent::FootOpened`) and the
//!   window does what it does for its other text entries: `HostView::focus_gpui` in the main
//!   window, `Overlay::make_key` in the peek's panel (which also holds the peek out while the
//!   popover is open: `FootClosed` lets it go).
//!
//! - **The hand-off** (P5 review M1, L2, L7): every way a popover can end goes through one function
//!   (`Foot::end`) and one pure machine (`Session`): the window is told (`FootClosed`, which lets go
//!   of the peek), and the page gets the keyboard back (`FocusPage`) unless something else took it.
//!   An app switch does not end it (a typed name survives), a profile switch does (a card would
//!   create in the other profile), and so does the foot going away (the flag off, the tabs moved
//!   to the top: `on_release`).
//!
//! `FootModel` and its layout maths are the pure part (no GPUI): what shows for a state (nothing
//! with the `spaces` flag off or with the tabs across the top), and how many icons fit the
//! sidebar's width (the rest go to "…"). The `Foot` view is made by `entity` once per window that
//! draws the sidebar (the main window, and the peek's panel, each its own: GPUI keeps it as the
//! window's element state) and handed to `sidebar::Parts`. A window asks for it on every frame
//! the flag is on and the tabs are on the left, whether or not the sidebar is drawn (folded, it
//! is kept with no width); it is dropped, and a popover open in it with it, only when the flag
//! goes off or the tabs move to the top.

use emblem_blueprint::TabsPosition;
use emblem_domain::BrowserState;
use emblem_primitives::{ProfileId, SpaceId};
use emblem_sys_mac::trampoline;
use gpui::{
    AnyElement, App, Context, ElementId, Entity, FocusHandle, FontWeight, KeyDownEvent,
    MouseButton, MouseDownEvent, MouseMoveEvent, ScrollHandle, Stateful, Subscription, WeakEntity,
    Window, div, prelude::*, px,
};

use crate::app::{Browser, BrowserEvent, with_browser};
use crate::menu::CardKind;
use crate::ui::guarded;
use crate::ui::popover::{
    self, Content, GAP_ABOVE, Key, MENU_W, Outcome, Popover, left_for, width_for,
};
use crate::ui::space_forms::{
    self, Action, Card, CardEvent, CardView, Command, Subject, overflow_menu, profile_menu,
    space_menu,
};
use crate::ui::theme::Theme;
use crate::ui::window::WindowView;

// ---- the maths: sizes and what fits -------------------------------------------------------------------

/// A button of the foot: a square this many points on a side.
pub const BTN: f32 = 26.;
/// The gap between buttons (Search's `HStack(spacing: 2)`).
pub const GAP: f32 = 2.;
/// The padding at the row's sides, as the other rows of the sidebar have.
pub const PAD_X: f32 = 8.;
/// The padding above the row (under the "New tab" row) and below it.
const PAD_TOP: f32 = 2.;
const PAD_BOTTOM: f32 = 8.;
/// The foot's height: the button and its padding. Fixed, so the list above it (`flex_1`) takes
/// what is left and `sidebar::split` and the list's height maths hold.
pub const FOOT_H: f32 = BTN + PAD_TOP + PAD_BOTTOM;
/// The profile badge's circle (Search's `ProfileBadge`: a 17 pt circle in a 26 pt button).
pub const BADGE_D: f32 = 17.;
/// A button's corner radius, the sidebar rows'.
const BTN_R: f32 = 8.;
/// The most buttons the maths counts: a bound for its loop (the widest sidebar holds 14).
const MAX_SLOTS: usize = 64;

/// `n` as an `f32` (a small count: exact).
fn f(n: usize) -> f32 {
    f32::from(u16::try_from(n).unwrap_or(u16::MAX))
}

/// A width the maths can use.
fn usable(width: f32) -> f32 {
    if width.is_finite() { width.max(0.) } else { 0. }
}

/// How many buttons fit a sidebar `width` points wide: the row's room (the width less the padding
/// at its sides) holds `n` buttons when `n * BTN + (n - 1) * GAP` points do.
pub fn slots(width: f32) -> usize {
    let room = usable(width) - 2. * PAD_X;
    let mut n = 0;
    while n < MAX_SLOTS && f(n + 1) * BTN + f(n) * GAP <= room {
        n += 1;
    }
    n
}

/// The x of the middle of button `slot`, from the sidebar's left edge: where a popover hangs.
pub fn center_x(slot: usize) -> f32 {
    PAD_X + f(slot) * (BTN + GAP) + BTN / 2.
}

/// One space as the foot shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FootSpace {
    pub id: SpaceId,
    pub icon: String,
    pub name: String,
    pub current: bool,
}

/// What the foot shows for a state. Pure: built from `BrowserState`, tested without a window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FootModel {
    /// Is there a foot at all? Not with the `spaces` flag off, nor with the tabs across the top
    /// (spaces are reached by menu and ⌃1 to ⌃9 there).
    pub visible: bool,
    pub spaces: Vec<FootSpace>,
    /// The current profile's first letter, upper case; only with two or more profiles.
    pub badge: Option<char>,
    /// The `+` button.
    pub plus: bool,
}

/// What a button of the row is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Item {
    Badge,
    /// The space at this index of `FootModel::spaces`.
    Space(usize),
    /// "…": the spaces that did not fit.
    More,
    Plus,
}

/// The buttons that fit, in order, and the spaces that did not.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layout {
    pub items: Vec<Item>,
    /// Indices into `FootModel::spaces`, in order: what the "…" menu lists.
    pub overflow: Vec<usize>,
}

impl FootModel {
    /// A foot that shows nothing.
    fn hidden() -> FootModel {
        FootModel {
            visible: false,
            spaces: Vec::new(),
            badge: None,
            plus: false,
        }
    }

    pub fn of(state: &BrowserState) -> FootModel {
        let visible =
            state.settings.flags.spaces && state.settings.tabs_position == TabsPosition::Left;
        if !visible {
            return FootModel::hidden();
        }
        let current = state.spaces.current();
        FootModel {
            visible,
            spaces: state
                .spaces
                .list()
                .iter()
                .map(|s| FootSpace {
                    id: s.id,
                    icon: s.icon.clone(),
                    name: s.name.clone(),
                    current: s.id == current,
                })
                .collect(),
            badge: state
                .profiles
                .several()
                .then(|| state.profiles.current_profile().name.chars().next())
                .flatten()
                .and_then(|c| c.to_uppercase().next()),
            // At the limit a New Space card could not succeed: no `+` (P5 review M2).
            plus: !space_forms::at_space_cap(state),
        }
    }

    /// The buttons for a sidebar `width` wide. The badge comes first and `+` last. When the
    /// spaces do not all fit, the last button before `+` is "…" and the spaces that did not fit go
    /// to its menu; the current space always stays in the row (it takes the place of the last one
    /// shown), and at least one space is shown.
    pub fn layout(&self, width: f32) -> Layout {
        if !self.visible {
            return Layout {
                items: Vec::new(),
                overflow: Vec::new(),
            };
        }
        let fixed = usize::from(self.badge.is_some()) + usize::from(self.plus);
        let room = slots(width).saturating_sub(fixed);
        let count = self.spaces.len();
        let (shown, overflow): (Vec<usize>, Vec<usize>) = if count <= room {
            ((0..count).collect(), Vec::new())
        } else {
            // "…" takes a slot of its own; one space is always shown.
            let fit = room.saturating_sub(1).max(1).min(count);
            let current = self.spaces.iter().position(|s| s.current);
            let mut shown: Vec<usize> = (0..fit).collect();
            if let Some(current) = current.filter(|c| *c >= fit)
                && let Some(last) = shown.last_mut()
            {
                *last = current;
            }
            let overflow = (0..count).filter(|i| !shown.contains(i)).collect();
            (shown, overflow)
        };
        let mut items = Vec::with_capacity(shown.len() + 3);
        if self.badge.is_some() {
            items.push(Item::Badge);
        }
        items.extend(shown.into_iter().map(Item::Space));
        if !overflow.is_empty() {
            items.push(Item::More);
        }
        if self.plus {
            items.push(Item::Plus);
        }
        Layout { items, overflow }
    }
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
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Anchor {
    Badge,
    Plus,
    More,
    Space(SpaceId),
}

/// The foot as a view: the row, and the popover over it.
pub struct Foot {
    browser: Entity<Browser>,
    /// The main window's view, which a tab press reports to (`tab_row::run`).
    root: WeakEntity<WindowView>,
    /// Whether this foot is the peek's panel's (a window of its own, a child of the main one) and
    /// not the main window's: it takes the keyboard by making the panel the key window.
    panel: bool,
    /// The sidebar's width as the window drew it, for what fits and for the popover's clamp.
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
    /// again at once (a second press on `+` closes its card).
    closed_by_press: Option<Anchor>,
    /// What the window has been told of the popover (`Session`): the one place that knows whether
    /// it owes the page the keyboard.
    session: Session,
    _focus_out: Subscription,
    /// The peek's panel only: losing the key window lets go of the peek (`FootClosed`).
    _active: Option<Subscription>,
    /// The browser changing: a profile switch closes the popover (`state_changed`).
    _watch: Subscription,
    /// This foot being dropped (the flag off, the tabs moved to the top, the panel's window closed)
    /// ends a popover that is open in it (`released`).
    _release: Subscription,
}

/// The foot's view for this window, or `None` when there is no foot (the flag is off, the tabs are
/// across the top): the window's own state for it is dropped then, and a popover that was open goes
/// with it. `width` is the sidebar's width in this window; `panel` says whether the window is the
/// peek's panel. Call it before reading the browser's state for the frame (it needs the app
/// mutably).
pub fn entity(
    window: &mut Window,
    cx: &mut App,
    browser: &Entity<Browser>,
    root: WeakEntity<WindowView>,
    width: f32,
    panel: bool,
) -> Option<Entity<Foot>> {
    if !FootModel::of(browser.read(cx).state()).visible {
        return None;
    }
    let browser = browser.clone();
    let foot = window.use_keyed_state("sidebar-foot", cx, move |window, cx| {
        Foot::new(browser, root, panel, window, cx)
    });
    foot.update(cx, |foot, _| foot.width = usable(width));
    Some(foot)
}

/// The foot as the element `Parts` carries.
pub fn part(foot: &Option<Entity<Foot>>) -> Option<AnyElement> {
    foot.as_ref().map(|f| f.clone().into_any_element())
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
    /// would make its space or profile in the one now showing).
    fn state_changed(&mut self, cx: &mut Context<Foot>) {
        if !self.session.is_open() {
            return;
        }
        let now = self.browser.read(cx).state().profiles.current().clone();
        if self.session.profile_changed(&now) {
            self.end(Ended::Answered, cx);
        }
    }

    /// The foot is being dropped (the flag went off, the tabs moved to the top, the panel's window
    /// closed): a popover open in it ends with it, and the window is told. The popover had the
    /// keyboard and its handles go with it, so the main window's page gets it back; the panel's
    /// window gives the key back by itself.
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
        self.pop.open_menu(x, rows);
        self.anchor = Some((anchor, x));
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
    /// Profile…, Delete Profile…): the card the foot's own menus open, hung from the `+`.
    pub fn open_kind(&mut self, kind: CardKind, window: &mut Window, cx: &mut Context<Foot>) {
        let card = space_forms::card_for(kind, self.browser.read(cx).state());
        let model = self.model(cx);
        let slot = model
            .layout(self.sidebar_w())
            .items
            .iter()
            .position(|i| *i == Item::Plus)
            .unwrap_or(0);
        self.open_card(Anchor::Plus, center_x(slot), &card, window, cx);
    }

    /// Opens `card` where the popover that is open (or was, a moment ago) hangs from.
    fn open_here(&mut self, card: &Card, window: &mut Window, cx: &mut Context<Foot>) {
        let (anchor, x) = self.anchor.unwrap_or((Anchor::Plus, center_x(0)));
        self.open_card(anchor, x, card, window, cx);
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
        if !space_forms::action_is_current(&action, self.browser.read(cx).state()) {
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

    /// A left press on a button of the row.
    fn pressed(&mut self, item: Item, slot: usize, window: &mut Window, cx: &mut Context<Foot>) {
        let model = self.model(cx);
        let x = center_x(slot);
        match item {
            Item::Space(index) => {
                if let Some(space) = model.spaces.get(index).filter(|s| !s.current) {
                    if self.session.is_open() {
                        self.end_later(window, cx);
                    }
                    self.run(&space_forms::enter(space.id), window, cx);
                }
            }
            Item::Plus => {
                if self.closed_by_press != Some(Anchor::Plus) {
                    self.open_card(Anchor::Plus, x, &Card::NewSpace, window, cx);
                }
            }
            Item::Badge => {
                if self.closed_by_press != Some(Anchor::Badge) {
                    let rows = profile_menu(self.browser.read(cx).state());
                    self.open_menu(Anchor::Badge, x, rows, window, cx);
                }
            }
            Item::More => {
                if self.closed_by_press != Some(Anchor::More) {
                    let ids: Vec<SpaceId> = model
                        .layout(self.sidebar_w())
                        .overflow
                        .iter()
                        .filter_map(|i| model.spaces.get(*i).map(|s| s.id))
                        .collect();
                    let rows = overflow_menu(self.browser.read(cx).state(), &ids);
                    self.open_menu(Anchor::More, x, rows, window, cx);
                }
            }
        }
    }

    /// A right press on a space: its menu.
    fn context(
        &mut self,
        space: SpaceId,
        slot: usize,
        window: &mut Window,
        cx: &mut Context<Foot>,
    ) {
        let rows = space_menu(self.browser.read(cx).state(), space);
        self.open_menu(Anchor::Space(space), center_x(slot), rows, window, cx);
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
                if let Some(row) = self.pop.focus().and_then(|f| self.scroll_row(f)) {
                    self.menu_scroll.scroll_to_item(row);
                }
                cx.notify();
            }
            Outcome::Closed => self.finish(cx),
            Outcome::Picked(action) => self.act(action, window, cx),
        }
        cx.stop_propagation();
    }

    /// The index of row `row` among the rows that scroll (`None` for a pinned row, which is
    /// always in view).
    fn scroll_row(&self, row: usize) -> Option<usize> {
        match self.pop.content()? {
            Content::Menu { rows, .. } => popover::scroll_index(rows, row),
            Content::Card(_) => None,
        }
    }

    fn pick(&mut self, index: usize, window: &mut Window, cx: &mut Context<Foot>) {
        if let Some(action) = self.pop.pick(index) {
            self.act(action, window, cx);
        }
    }

    // ---- drawing --------------------------------------------------------------------------------

    /// A button of the row: a rounded square on the sidebar's hover grey, or on its selected grey
    /// when `on` (the current space), as a row of tabs is.
    fn tile(id: impl Into<ElementId>, on: bool, theme: Theme) -> Stateful<gpui::Div> {
        div()
            .id(id)
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(BTN))
            .rounded(px(BTN_R))
            .when(on, |d| d.bg(theme.side_selected))
            .when(!on, |d| d.hover(|s| s.bg(theme.side_hover)))
    }

    /// The profile badge: its letter in a circle, dim until the pointer is over it.
    fn badge(letter: char, theme: Theme) -> Stateful<gpui::Div> {
        Foot::tile("foot-badge", false, theme)
            .group("foot-badge")
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(BADGE_D))
                    .rounded_full()
                    .border_1()
                    .border_color(theme.ink_dim)
                    .text_size(px(10.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.ink_dim)
                    .group_hover("foot-badge", |s| {
                        s.text_color(theme.ink).border_color(theme.ink)
                    })
                    .child(letter.to_string()),
            )
    }

    /// The popover over the row, when one is open.
    fn popover(&self, theme: Theme, window: &Window, cx: &mut Context<Foot>) -> Option<AnyElement> {
        let anchor = self.pop.anchor()?;
        let sidebar = self.sidebar_w();
        let bottom = FOOT_H + GAP_ABOVE;
        let max_h = popover::max_height(f32::from(window.viewport_size().height), bottom);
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
                popover::panel(
                    left_for(anchor, width, sidebar),
                    width,
                    bottom,
                    max_h,
                    theme,
                )
                .child(body)
            }
            Content::Card(_) => {
                let width = width_for(space_forms::CARD_W, sidebar);
                let panel = popover::panel(
                    left_for(anchor, width, sidebar),
                    width,
                    bottom,
                    max_h,
                    theme,
                );
                match &self.card {
                    Some(card) => panel.child(card.clone()),
                    None => panel,
                }
            }
        };
        Some(
            frame
                .track_focus(&self.focus)
                .on_key_down(cx.listener(guarded(
                    |this: &mut Foot,
                     e: &KeyDownEvent,
                     window: &mut Window,
                     cx: &mut Context<Foot>| this.key_down(e, window, cx),
                )))
                .on_mouse_down_out(cx.listener(guarded(
                    |this: &mut Foot,
                     _: &MouseDownEvent,
                     window: &mut Window,
                     cx: &mut Context<Foot>| this.pressed_outside(window, cx),
                )))
                .into_any_element(),
        )
    }
}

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
        let layout = model.layout(self.sidebar_w());
        let buttons: Vec<AnyElement> = layout
            .items
            .iter()
            .enumerate()
            .map(|(slot, item)| {
                let item = *item;
                let button = match item {
                    Item::Badge => Foot::badge(model.badge.unwrap_or('?'), theme),
                    Item::Space(index) => {
                        let space = model.spaces.get(index);
                        let current = space.is_some_and(|s| s.current);
                        let id = space.map(|s| s.id);
                        let button = Foot::tile(("foot-space", slot), current, theme)
                            .text_size(px(15.))
                            .child(space.map(|s| s.icon.clone()).unwrap_or_default());
                        match id {
                            Some(id) => button.on_mouse_down(
                                MouseButton::Right,
                                cx.listener(guarded(
                                    move |this: &mut Foot,
                                          _: &MouseDownEvent,
                                          window: &mut Window,
                                          cx: &mut Context<Foot>| {
                                        this.context(id, slot, window, cx);
                                    },
                                )),
                            ),
                            None => button,
                        }
                    }
                    Item::More => Foot::tile("foot-more", false, theme)
                        .text_size(px(13.))
                        .text_color(theme.ink_dim)
                        .child("\u{2026}"),
                    Item::Plus => Foot::tile("foot-plus", false, theme)
                        .text_size(px(15.))
                        .text_color(theme.ink_dim)
                        .child("+"),
                };
                button
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(guarded(
                            move |this: &mut Foot,
                                  _: &MouseDownEvent,
                                  window: &mut Window,
                                  cx: &mut Context<Foot>| {
                                this.pressed(item, slot, window, cx);
                            },
                        )),
                    )
                    .into_any_element()
            })
            .collect();
        let row = div()
            .flex()
            .items_center()
            .gap(px(GAP))
            .w_full()
            .h_full()
            .overflow_hidden()
            .px(px(PAD_X))
            .pt(px(PAD_TOP))
            .pb(px(PAD_BOTTOM))
            .children(buttons);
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

    #[test]
    fn with_the_flag_off_the_foot_shows_nothing() {
        let mut st = state(3, 1, &[("personal", "Personal"), ("p2", "Work")]);
        st.settings.flags.spaces = false;
        let model = FootModel::of(&st);
        assert!(!model.visible);
        assert!(model.spaces.is_empty());
        assert_eq!(model.badge, None);
        assert!(!model.plus);
        assert_eq!(model.layout(240.).items, []);
        // The default state has the flag off: the sidebar is as it was.
        assert!(!FootModel::of(&BrowserState::default()).visible);
    }

    #[test]
    fn with_the_tabs_across_the_top_there_is_no_foot() {
        let mut st = state(3, 1, &[]);
        st.settings.tabs_position = TabsPosition::Top;
        assert_eq!(FootModel::of(&st), FootModel::hidden());
        st.settings.tabs_position = TabsPosition::Left;
        assert!(FootModel::of(&st).visible);
    }

    #[test]
    fn one_space_shows_its_icon_and_plus() {
        let st = state(1, 1, &[]);
        let model = FootModel::of(&st);
        assert!(model.visible && model.plus);
        assert_eq!(model.badge, None);
        assert_eq!(model.spaces.len(), 1);
        assert_eq!(model.spaces[0].icon, "🏠");
        assert_eq!(model.spaces[0].name, "Personal");
        assert_eq!(model.layout(SIDEBAR_W).items, [Item::Space(0), Item::Plus]);
    }

    #[test]
    fn the_badge_shows_only_with_two_profiles_and_is_the_current_ones_first_letter() {
        let one = state(1, 1, &[]);
        assert_eq!(FootModel::of(&one).badge, None);
        let one_listed = state(1, 1, &[("personal", "Personal")]);
        assert_eq!(FootModel::of(&one_listed).badge, None);
        let two = state(1, 1, &[("personal", "Personal"), ("p2", "work")]);
        assert_eq!(FootModel::of(&two).badge, Some('P'));
        // The current profile's letter, upper case, whatever the case it was typed in.
        let mut on_work = two.clone();
        on_work.profiles = Profiles::from_parts(
            on_work.profiles.list().to_vec(),
            ProfileId::parse("p2").unwrap(),
        );
        assert_eq!(FootModel::of(&on_work).badge, Some('W'));
        assert_eq!(
            FootModel::of(&on_work).layout(SIDEBAR_W).items,
            [Item::Badge, Item::Space(0), Item::Plus]
        );
    }

    #[test]
    fn the_current_space_is_marked_and_names_and_icons_are_as_given() {
        let st = state(3, 2, &[]);
        let model = FootModel::of(&st);
        let marked: Vec<bool> = model.spaces.iter().map(|s| s.current).collect();
        assert_eq!(marked, [false, true, false]);
        let names: Vec<&str> = model.spaces.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["Personal", "Space 2", "Space 3"]);
        assert_eq!(model.spaces[2].icon, "💼");
        assert_eq!(model.spaces[1].id, SpaceId::from_raw(2));
    }

    /// The width maths at the sidebar's narrowest (180 points): the row's room is 164, and a
    /// button takes 26 and 2 of gap, so five fit.
    #[test]
    fn five_buttons_fit_the_narrowest_sidebar() {
        assert_eq!(SIDEBAR_MIN, 180.);
        assert_eq!(slots(SIDEBAR_MIN), 5);
        assert_eq!(slots(SIDEBAR_W), 8);
        assert_eq!(slots(SIDEBAR_MAX), 14);
        // The edges: exactly enough for n buttons, and a point short.
        let room = |n: usize| 2. * PAD_X + f(n) * BTN + f(n - 1) * GAP;
        assert_eq!(slots(room(6)), 6);
        assert_eq!(slots(room(6) - 0.5), 5);
        assert_eq!(slots(0.), 0);
        assert_eq!(slots(f32::NAN), 0);
        assert_eq!(slots(f32::NEG_INFINITY), 0);
        assert_eq!(slots(1.0e9), MAX_SLOTS);
    }

    #[test]
    fn at_180_points_the_spaces_that_do_not_fit_go_to_the_more_menu() {
        // Without a badge: 5 slots, `+` takes one, so four spaces fit...
        let four = FootModel::of(&state(4, 1, &[])).layout(SIDEBAR_MIN);
        assert_eq!(
            four.items,
            [
                Item::Space(0),
                Item::Space(1),
                Item::Space(2),
                Item::Space(3),
                Item::Plus
            ]
        );
        assert!(four.overflow.is_empty());
        // ...a fifth does not: "…" takes a slot, so three show and two go to its menu.
        let five = FootModel::of(&state(5, 1, &[])).layout(SIDEBAR_MIN);
        assert_eq!(
            five.items,
            [
                Item::Space(0),
                Item::Space(1),
                Item::Space(2),
                Item::More,
                Item::Plus
            ]
        );
        assert_eq!(five.overflow, [3, 4]);
        // With the badge there is one slot less: two spaces show.
        let badged = state(5, 1, &[("personal", "Personal"), ("p2", "Work")]);
        let layout = FootModel::of(&badged).layout(SIDEBAR_MIN);
        assert_eq!(
            layout.items,
            [
                Item::Badge,
                Item::Space(0),
                Item::Space(1),
                Item::More,
                Item::Plus
            ]
        );
        assert_eq!(layout.overflow, [2, 3, 4]);
    }

    #[test]
    fn more_than_seven_spaces_collapse_at_the_default_width() {
        let seven = FootModel::of(&state(7, 1, &[])).layout(SIDEBAR_W);
        assert!(seven.overflow.is_empty());
        assert_eq!(seven.items.len(), 8);
        let eight = FootModel::of(&state(8, 1, &[])).layout(SIDEBAR_W);
        assert_eq!(eight.overflow, [6, 7]);
        assert_eq!(eight.items.len(), 8, "six spaces, the more button and plus");
    }

    #[test]
    fn the_current_space_always_stays_in_the_row() {
        // Space 5 of 5 at 180: it takes the place of the last one shown.
        let layout = FootModel::of(&state(5, 5, &[])).layout(SIDEBAR_MIN);
        assert_eq!(
            layout.items,
            [
                Item::Space(0),
                Item::Space(1),
                Item::Space(4),
                Item::More,
                Item::Plus
            ]
        );
        assert_eq!(layout.overflow, [2, 3]);
        // Even with room for one only.
        let tight = FootModel::of(&state(5, 4, &[("personal", "Personal"), ("p2", "Work")]))
            .layout(2. * PAD_X + 4. * BTN + 3. * GAP);
        assert_eq!(
            tight.items,
            [Item::Badge, Item::Space(3), Item::More, Item::Plus]
        );
        assert_eq!(tight.overflow, [0, 1, 2, 4]);
    }

    /// Whatever the width and the number of spaces: every space is in the row or in the "…" menu,
    /// once, in order; the row never has more buttons than the width holds (except the one space
    /// that always shows); the current space is in the row; and the last button's right edge is
    /// inside the sidebar's padding.
    #[test]
    fn every_space_is_in_the_row_or_in_the_menu_at_every_width() {
        for profiles in [vec![], vec![("personal", "Personal"), ("p2", "Work")]] {
            for n in 1..=30_u64 {
                for current in [1, n / 2 + 1, n] {
                    let model = FootModel::of(&state(n, current, &profiles));
                    for width in (180..=420).step_by(7) {
                        let width = f32::from(u16::try_from(width).unwrap());
                        let layout = model.layout(width);
                        let shown: Vec<usize> = layout
                            .items
                            .iter()
                            .filter_map(|i| match i {
                                Item::Space(k) => Some(*k),
                                _ => None,
                            })
                            .collect();
                        let mut all: Vec<usize> =
                            shown.iter().chain(&layout.overflow).copied().collect();
                        all.sort_unstable();
                        assert_eq!(
                            all,
                            (0..model.spaces.len()).collect::<Vec<_>>(),
                            "n {n} width {width}"
                        );
                        assert!(shown.windows(2).all(|w| w[0] < w[1]), "in order");
                        assert!(layout.overflow.windows(2).all(|w| w[0] < w[1]));
                        let current_index = model.spaces.iter().position(|s| s.current).unwrap();
                        assert!(shown.contains(&current_index), "n {n} width {width}");
                        assert_eq!(
                            layout.items.contains(&Item::More),
                            !layout.overflow.is_empty()
                        );
                        assert_eq!(layout.items.last(), Some(&Item::Plus));
                        assert!(layout.items.len() <= slots(width), "n {n} width {width}");
                        let last_edge = center_x(layout.items.len() - 1) + BTN / 2.;
                        assert!(last_edge <= width - PAD_X + 0.001, "n {n} width {width}");
                    }
                }
            }
        }
    }

    #[test]
    fn a_button_is_centred_where_the_row_puts_it() {
        assert_eq!(center_x(0), PAD_X + 13.);
        assert_eq!(center_x(1), PAD_X + 13. + 28.);
        assert_eq!(FOOT_H, 36.);
    }
    // ---- P5 review M2: the limit hides the `+` -------------------------------------------------

    /// One row per state of the foot: what the model says for each situation the sidebar can be in.
    #[test]
    fn the_model_has_a_row_for_each_state() {
        let two = [("personal", "Personal"), ("p2", "Work")];
        let mut top = state(3, 1, &[]);
        top.settings.tabs_position = TabsPosition::Top;
        let mut off = state(3, 1, &[]);
        off.settings.flags.spaces = false;
        /// What the model should say for a state: visible, how many spaces, the badge, the `+`.
        struct Case {
            name: &'static str,
            state: BrowserState,
            want: (bool, usize, Option<char>, bool),
        }
        let case = |name, state, want| Case { name, state, want };
        let rows = [
            case("flag off", off, (false, 0, None, false)),
            case("tabs on top", top, (false, 0, None, false)),
            case("one space", state(1, 1, &[]), (true, 1, None, true)),
            case("three spaces", state(3, 2, &[]), (true, 3, None, true)),
            case(
                "two profiles",
                state(3, 1, &two),
                (true, 3, Some('P'), true),
            ),
            case(
                "31 spaces: room for one more",
                state(31, 1, &[]),
                (true, 31, None, true),
            ),
            case(
                "32 spaces: no `+`",
                state(32, 1, &[]),
                (true, 32, None, false),
            ),
        ];
        for Case { name, state, want } in rows {
            let model = FootModel::of(&state);
            assert_eq!(
                (model.visible, model.spaces.len(), model.badge, model.plus),
                want,
                "{name}"
            );
        }
    }

    #[test]
    fn at_32_spaces_the_row_has_no_plus_and_the_icons_still_fit_or_go_to_the_menu() {
        let full = FootModel::of(&state(32, 5, &[]));
        for width in [180., 240., 420.] {
            let layout = full.layout(width);
            assert!(!layout.items.contains(&Item::Plus), "{width}");
            assert!(layout.items.len() <= slots(width), "{width}");
            // Every space is still in the row or in the menu, once.
            let shown = layout
                .items
                .iter()
                .filter(|i| matches!(i, Item::Space(_)))
                .count();
            assert_eq!(shown + layout.overflow.len(), 32, "{width}");
        }
        // 31 has it, at the same widths.
        let room = FootModel::of(&state(31, 1, &[]));
        assert_eq!(room.layout(420.).items.last(), Some(&Item::Plus));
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
}
