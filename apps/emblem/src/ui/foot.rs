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
//!   the same path the window takes for a find bar or a dialog); an outside click leaves the
//!   keyboard where the click put it.
//!
//! `FootModel` and its layout maths are the pure part (no GPUI): what shows for a state (nothing
//! with the `spaces` flag off or with the tabs across the top), and how many icons fit the
//! sidebar's width (the rest go to "…"). The `Foot` view is made by `entity` once per window that
//! draws the sidebar (the main window, and the peek's panel, each its own: GPUI keeps it as the
//! window's element state) and handed to `sidebar::Parts`.

use emblem_blueprint::TabsPosition;
use emblem_domain::BrowserState;
use emblem_primitives::SpaceId;
use emblem_sys_mac::trampoline;
use gpui::{
    AnyElement, App, Context, ElementId, Entity, FocusHandle, FontWeight, KeyDownEvent,
    MouseButton, MouseDownEvent, MouseMoveEvent, Stateful, Subscription, WeakEntity, Window, div,
    prelude::*, px,
};

use crate::app::{Browser, BrowserEvent};
use crate::ui::guarded;
use crate::ui::popover::{
    self, Content, GAP_ABOVE, Key, MENU_W, Outcome, Popover, left_for, width_for,
};
use crate::ui::space_forms::{
    self, Action, Card, CardEvent, CardView, Command, overflow_menu, profile_menu, space_menu,
};
use crate::ui::tab_row::run;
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
            plus: true,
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
    /// The sidebar's width as the window drew it, for what fits and for the popover's clamp.
    width: f32,
    pop: Popover<Action, Card>,
    /// What the open popover hangs from, and the x of it. Kept past a pick (which closes the state
    /// machine), so that the card a menu row opens hangs from the same place.
    anchor: Option<(Anchor, f32)>,
    /// The open card's view and its subscription.
    card: Option<Entity<CardView>>,
    _card: Option<Subscription>,
    /// What the popover's keys go to (a menu's rows have no focus of their own).
    focus: FocusHandle,
    /// The press that has just closed the popover, so that the button it landed on does not open it
    /// again at once (a second press on `+` closes its card).
    closed_by_press: Option<Anchor>,
    _focus_out: Subscription,
}

/// The foot's view for this window, or `None` when there is no foot (the flag is off, the tabs are
/// across the top): the window's own state for it is dropped then, and a popover that was open goes
/// with it. `width` is the sidebar's width in this window. Call it before reading the browser's
/// state for the frame (it needs the app mutably).
pub fn entity(
    window: &mut Window,
    cx: &mut App,
    browser: &Entity<Browser>,
    root: WeakEntity<WindowView>,
    width: f32,
) -> Option<Entity<Foot>> {
    if !FootModel::of(browser.read(cx).state()).visible {
        return None;
    }
    let browser = browser.clone();
    let foot = window.use_keyed_state("sidebar-foot", cx, move |window, cx| {
        Foot::new(browser, root, window, cx)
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
        window: &mut Window,
        cx: &mut Context<Foot>,
    ) -> Foot {
        let focus = cx.focus_handle();
        // The keyboard leaving the popover (a click on a page takes it) closes it.
        let out = cx.on_focus_out(&focus, window, |this, _, _, cx| {
            trampoline::guard(|| this.dismiss(cx));
        });
        Foot {
            browser,
            root,
            width: 0.,
            pop: Popover::default(),
            anchor: None,
            card: None,
            _card: None,
            focus,
            closed_by_press: None,
            _focus_out: out,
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

    /// The popover is closed and its card forgotten; the keyboard is left where it is.
    fn dismiss(&mut self, cx: &mut Context<Foot>) {
        let was = self.pop.close();
        self.anchor = None;
        self.card = None;
        self._card = None;
        if was {
            cx.notify();
        }
    }

    /// The popover is closed by the person's own answer: the page gets the keyboard back.
    fn finish(&mut self, cx: &mut Context<Foot>) {
        self.dismiss(cx);
        self.browser
            .update(cx, |_, cx| cx.emit(BrowserEvent::FocusPage));
    }

    /// Takes the keyboard for the popover, in whichever window it is open in (the peek's panel is
    /// a window of its own that is not the key one until it is asked).
    fn take_keyboard(&self, window: &mut Window, cx: &mut Context<Foot>) {
        if !window.is_window_active() {
            window.activate_window();
        }
        window.focus(&self.focus, cx);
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
        let Some(spec) = space_forms::spec(card, self.browser.read(cx).state()) else {
            return;
        };
        let width = width_for(space_forms::CARD_W, self.sidebar_w());
        let view = cx.new(|cx| CardView::new(spec, width, window, cx));
        let sub = cx.subscribe_in(&view, window, |this, _, e: &CardEvent, window, cx| {
            trampoline::guard(|| this.on_card(e, window, cx));
        });
        self.card = Some(view);
        self._card = Some(sub);
        self.pop.open_card(x, card.clone());
        self.anchor = Some((anchor, x));
        if !window.is_window_active() {
            window.activate_window();
        }
        cx.notify();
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
                // Closed first, and the page told to take the keyboard: a command that wants the
                // address field (a new space opens a blank tab) asks for it after.
                self.finish(cx);
                self.run(command, window, cx);
            }
            CardEvent::Close => self.finish(cx),
            CardEvent::Open(card) => self.open_here(card, window, cx),
        }
    }

    fn run(&self, command: &Command, window: &mut Window, cx: &mut Context<Foot>) {
        run(
            &self.browser,
            &self.root,
            command.id,
            command.params.clone(),
            window,
            cx,
        );
    }

    /// A row of the menu was chosen (clicked, or Return on it).
    fn act(&mut self, action: Action, window: &mut Window, cx: &mut Context<Foot>) {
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
                    self.dismiss(cx);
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
    /// open it again.
    fn pressed_outside(&mut self, window: &mut Window, cx: &mut Context<Foot>) {
        self.closed_by_press = self.anchor.map(|(anchor, _)| anchor);
        self.dismiss(cx);
        cx.defer_in(window, |this, _, _| this.closed_by_press = None);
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
            Outcome::Moved => cx.notify(),
            Outcome::Closed => self.finish(cx),
            Outcome::Picked(action) => self.act(action, window, cx),
        }
        cx.stop_propagation();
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
                let body = popover::menu(rows, self.pop.focus(), theme, |i, row| {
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
                });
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
}
