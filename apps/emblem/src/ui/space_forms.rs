//! The menus and the cards of the sidebar's foot: what they say (the words are Search's, adapted),
//! which command each answer runs, and the card's view.
//!
//! The pure part comes first and is tested without a window:
//! - `space_menu`, `profile_menu` and `overflow_menu` build the rows of the popover menus from the
//!   state (a space's right-click menu, the profile badge's, the "…" entry's);
//! - `spec` says what a `Card` shows (its title, its words, its field, its buttons) for the state
//!   as it is, or nothing when what it is about has gone;
//! - `command_for` and `Action::command` turn an answer into the engine command it runs
//!   (`Command`: an id and its params, exactly the plan's contract). A view never touches state:
//!   the foot runs the command through `Browser::ui`, the path a menu item takes;
//! - `default_button` says which button Return presses. **Every destructive card defaults to
//!   Cancel**, and a source-level test holds the table to it.
//!
//! `CardView` is the card as a GPUI view: a name field (`TextInput`, every listener through
//! `guarded`), the icon grid, the signed-in switch, and buttons. A destructive confirm ignores
//! clicks for `CLICK_GUARD` after the card appears, as the dialog banner's buttons do (a page can
//! not be the reason, but the habit is the same: a click that lands on the card the moment it
//! appears is not an answer).

use std::time::Instant;

use emblem_domain::BrowserState;
use emblem_domain::spaces::{SPACE_ICONS, clean_name};
use emblem_primitives::{ProfileId, SpaceId};
use emblem_sys_mac::trampoline;
use gpui::{
    Context, Entity, EventEmitter, FocusHandle, FontWeight, KeyDownEvent, MouseButton,
    MouseDownEvent, MouseUpEvent, Rgba, Subscription, Window, div, prelude::*, px,
};
use serde_json::{Value, json};

use crate::ui::dialog_banner::click_counts;
use crate::ui::guarded;
use crate::ui::popover::Row;
use crate::ui::text_input::{InputEvent, TextInput};
use crate::ui::theme::Theme;

// ---- the words ----------------------------------------------------------------------------------

/// The two sign-in choices of a new space, and the status line of a space's menu.
pub const SIGNED_IN: &str = "Signed in";
pub const SIGNED_OUT: &str = "Signed out";
/// What each choice means, under the switch.
pub const SIGNED_IN_CAPTION: &str = "Signed in wherever your other spaces are.";
pub const SIGNED_OUT_CAPTION: &str = "Its own cookies and sign-ins, starting from none.";
/// What deleting a space does. TRUE for each kind: a signed-out space has a store of its own, which
/// is erased; a space that shares the profile's sign-ins erases nothing (Search's text claimed an
/// erase that did not happen for these; its review found it).
pub const DELETE_SIGNED_OUT: &str = "Its tabs close, and its cookies and sign-ins are erased from this Mac. History and bookmarks stay.";
pub const DELETE_SHARED: &str =
    "Its tabs close. Nothing else is erased: it shares sign-ins with your other spaces.";
/// What deleting a profile does.
pub const DELETE_PROFILE: &str = "Its spaces go with their tabs and pins, and its cookies, sign-ins, history and bookmarks are erased from this Mac.";
/// What a new profile is.
pub const NEW_PROFILE_DETAIL: &str =
    "A separate set of spaces with its own sign-ins, history and bookmarks.";
/// The footer link of the New Space card while there is one profile (the badge is hidden then).
pub const NEW_PROFILE_LINK: &str = "New profile\u{2026}";
/// The most characters a name may have (`emblem_domain::spaces::MAX_NAME_CHARS`), as the card says it.
const TOO_LONG: &str = "Up to 40 characters.";

// ---- what a menu or a card asks for ---------------------------------------------------------------

/// A command to run: an id and its params, as `Browser::ui` takes them.
#[derive(Debug, Clone, PartialEq)]
pub struct Command {
    pub id: &'static str,
    pub params: Value,
}

impl Command {
    fn new(id: &'static str, params: Value) -> Command {
        Command { id, params }
    }
}

/// The cards the foot can open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Card {
    NewSpace,
    RenameSpace(SpaceId),
    Icons(SpaceId),
    DeleteSpace(SpaceId),
    NewProfile,
    RenameProfile(ProfileId),
    DeleteProfile(ProfileId),
}

impl Card {
    /// Does it ask the person to erase something? (Its confirm is red, it defaults to Cancel, and
    /// its confirm ignores clicks for `CLICK_GUARD`.)
    pub const fn destructive(&self) -> bool {
        match self {
            Card::DeleteSpace(_) | Card::DeleteProfile(_) => true,
            Card::NewSpace
            | Card::RenameSpace(_)
            | Card::Icons(_)
            | Card::NewProfile
            | Card::RenameProfile(_) => false,
        }
    }
}

/// The two buttons of a card.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Button {
    Cancel,
    Confirm,
}

/// The button Return presses. **A destructive card's is Cancel** (the source-level test
/// `every_destructive_card_defaults_to_cancel` reads this function's text).
pub const fn default_button(card: &Card) -> Button {
    match card {
        Card::DeleteSpace(_) => Button::Cancel,
        Card::DeleteProfile(_) => Button::Cancel,
        Card::NewSpace => Button::Confirm,
        Card::RenameSpace(_) => Button::Confirm,
        Card::NewProfile => Button::Confirm,
        Card::RenameProfile(_) => Button::Confirm,
        Card::Icons(_) => Button::Cancel,
    }
}

/// What choosing a row of a foot menu asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// Go to this space (the "…" menu's rows).
    Enter(SpaceId),
    /// Open this card in place of the menu.
    Open(Card),
    /// Put the space at position `to` of the list.
    Move { space: SpaceId, to: usize },
    /// Go to this profile.
    SwitchProfile(ProfileId),
}

impl Action {
    /// The command it runs, when it runs one (`Open` only changes what is shown).
    pub fn command(&self) -> Option<Command> {
        match self {
            Action::Enter(space) => Some(enter(*space)),
            Action::Open(_) => None,
            Action::Move { space, to } => Some(Command::new(
                "space.move",
                json!({ "space": space.get(), "to": to }),
            )),
            Action::SwitchProfile(profile) => Some(Command::new(
                "profile.switch",
                json!({ "profile": profile.as_str() }),
            )),
        }
    }
}

/// `space.enter`: what a click on a space's icon runs.
pub fn enter(space: SpaceId) -> Command {
    Command::new("space.enter", json!({ "space": space.get() }))
}

/// Why a card would not run its command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FormError {
    /// No name (or only white space): the field takes the keyboard again.
    Empty,
    /// A name `clean_name` refuses: over 40 characters, or a control character.
    Invalid,
}

impl FormError {
    /// What the card says about it, when it says anything.
    pub fn note(self) -> Option<&'static str> {
        match self {
            FormError::Empty => None,
            FormError::Invalid => Some(TOO_LONG),
        }
    }
}

/// The command a card runs for `name`, `icon` and `shared` (the field, the chosen icon and the
/// signed-in switch; what a card does not have is ignored).
pub fn command_for(
    card: &Card,
    name: &str,
    icon: &str,
    shared: bool,
) -> Result<Command, FormError> {
    let named = || {
        if name.trim().is_empty() {
            Err(FormError::Empty)
        } else {
            clean_name(name).ok_or(FormError::Invalid)
        }
    };
    Ok(match card {
        Card::NewSpace => Command::new(
            "space.new",
            json!({ "name": named()?, "icon": icon, "sharesSignIns": shared }),
        ),
        Card::RenameSpace(space) => Command::new(
            "space.rename",
            json!({ "space": space.get(), "name": named()? }),
        ),
        Card::Icons(space) => Command::new(
            "space.setIcon",
            json!({ "space": space.get(), "icon": icon }),
        ),
        Card::DeleteSpace(space) => Command::new("space.delete", json!({ "space": space.get() })),
        Card::NewProfile => Command::new("profile.new", json!({ "name": named()? })),
        Card::RenameProfile(profile) => Command::new(
            "profile.rename",
            json!({ "profile": profile.as_str(), "name": named()? }),
        ),
        Card::DeleteProfile(profile) => {
            Command::new("profile.delete", json!({ "profile": profile.as_str() }))
        }
    })
}

// ---- the menus ---------------------------------------------------------------------------------------

/// The right-click menu of `space`: how it signs in (a status line), Rename, Icon, Move Left and
/// Move Right where there is room, `New Profile…` while there is one profile (the badge that
/// would offer it is hidden), and Delete (never on the first space). Empty when the space is gone.
pub fn space_menu(state: &BrowserState, space: SpaceId) -> Vec<Row<Action>> {
    let Some(at) = state.spaces.index_of(space) else {
        return Vec::new();
    };
    let Some(this) = state.spaces.get(space) else {
        return Vec::new();
    };
    let last = state.spaces.list().len().saturating_sub(1);
    let mut rows = vec![
        Row::status(if this.shares_sign_ins {
            SIGNED_IN
        } else {
            SIGNED_OUT
        }),
        Row::rule(),
        Row::item(
            format!("Rename \u{201c}{}\u{201d}\u{2026}", this.name),
            Action::Open(Card::RenameSpace(space)),
        ),
        Row::item("Icon", Action::Open(Card::Icons(space))).more(),
    ];
    if at > 0 {
        rows.push(Row::item(
            "Move Left",
            Action::Move {
                space,
                to: at.saturating_sub(1),
            },
        ));
    }
    if at < last {
        rows.push(Row::item(
            "Move Right",
            Action::Move {
                space,
                to: at.saturating_add(1),
            },
        ));
    }
    if !state.profiles.several() {
        rows.push(Row::rule());
        rows.push(Row::item(
            "New Profile\u{2026}",
            Action::Open(Card::NewProfile),
        ));
    }
    if space != SpaceId::FIRST {
        rows.push(Row::rule());
        rows.push(Row::item(
            format!("Delete \u{201c}{}\u{201d}\u{2026}", this.name),
            Action::Open(Card::DeleteSpace(space)),
        ));
    }
    rows
}

/// The profile badge's menu: every profile with a check on the current one, `New Profile…`, and
/// for the current one `Rename Profile…` and `Delete Profile…` (never on Personal).
pub fn profile_menu(state: &BrowserState) -> Vec<Row<Action>> {
    let current = state.profiles.current();
    let mut rows: Vec<Row<Action>> = state
        .profiles
        .list()
        .iter()
        .map(|p| {
            Row::item(p.name.clone(), Action::SwitchProfile(p.id.clone())).checked(&p.id == current)
        })
        .collect();
    rows.push(Row::rule());
    rows.push(Row::item(
        "New Profile\u{2026}",
        Action::Open(Card::NewProfile),
    ));
    rows.push(Row::item(
        "Rename Profile\u{2026}",
        Action::Open(Card::RenameProfile(current.clone())),
    ));
    if !current.is_personal() {
        rows.push(Row::item(
            "Delete Profile\u{2026}",
            Action::Open(Card::DeleteProfile(current.clone())),
        ));
    }
    rows
}

/// The "…" entry's menu: the spaces that did not fit the row, the current one checked.
pub fn overflow_menu(state: &BrowserState, spaces: &[SpaceId]) -> Vec<Row<Action>> {
    spaces
        .iter()
        .filter_map(|id| state.spaces.get(*id))
        .map(|s| {
            Row::item(format!("{}  {}", s.icon, s.name), Action::Enter(s.id))
                .checked(s.id == state.spaces.current())
        })
        .collect()
}

// ---- the cards ----------------------------------------------------------------------------------------

/// A card's name field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldSpec {
    pub placeholder: &'static str,
    pub initial: String,
}

/// What a card shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CardSpec {
    pub card: Card,
    pub title: String,
    /// The line under the title: a subtitle, or what a delete does.
    pub detail: Option<String>,
    pub field: Option<FieldSpec>,
    /// The icon the card starts on: the new space's (the first not in use), or the space's own.
    pub icon: Option<String>,
    /// The sign-in switch, and where it starts (New Space only).
    pub shared: Option<bool>,
    /// The confirm button's label (the icon grid has none: picking an icon is the answer).
    pub confirm: Option<&'static str>,
    /// A link under the buttons that opens another card.
    pub link: Option<(&'static str, Card)>,
}

/// What `card` shows for the state as it is. `None` when what it is about has gone (a space
/// deleted from a script while the card was being opened) or cannot be asked for (the first space
/// or Personal cannot be deleted).
pub fn spec(card: &Card, state: &BrowserState) -> Option<CardSpec> {
    let base = |title: String| CardSpec {
        card: card.clone(),
        title,
        detail: None,
        field: None,
        icon: None,
        shared: None,
        confirm: None,
        link: None,
    };
    let quoted = |name: &str| format!("Delete \u{201c}{name}\u{201d}?");
    Some(match card {
        Card::NewSpace => CardSpec {
            detail: Some("Its own tabs.".to_owned()),
            field: Some(FieldSpec {
                placeholder: "Name",
                initial: String::new(),
            }),
            icon: Some(state.spaces.next_icon().to_owned()),
            shared: Some(true),
            confirm: Some("Create"),
            link: (!state.profiles.several()).then_some((NEW_PROFILE_LINK, Card::NewProfile)),
            ..base("New space".to_owned())
        },
        Card::RenameSpace(id) => {
            let space = state.spaces.get(*id)?;
            CardSpec {
                field: Some(FieldSpec {
                    placeholder: "Name",
                    initial: space.name.clone(),
                }),
                confirm: Some("Rename"),
                ..base("Rename Space".to_owned())
            }
        }
        Card::Icons(id) => {
            let space = state.spaces.get(*id)?;
            CardSpec {
                icon: Some(space.icon.clone()),
                ..base("Icon".to_owned())
            }
        }
        Card::DeleteSpace(id) => {
            if *id == SpaceId::FIRST {
                return None;
            }
            let space = state.spaces.get(*id)?;
            CardSpec {
                detail: Some(
                    if space.shares_sign_ins {
                        DELETE_SHARED
                    } else {
                        DELETE_SIGNED_OUT
                    }
                    .to_owned(),
                ),
                confirm: Some("Delete"),
                ..base(quoted(&space.name))
            }
        }
        Card::NewProfile => CardSpec {
            detail: Some(NEW_PROFILE_DETAIL.to_owned()),
            field: Some(FieldSpec {
                placeholder: "Work",
                initial: String::new(),
            }),
            confirm: Some("Create"),
            ..base("New Profile".to_owned())
        },
        Card::RenameProfile(id) => {
            let profile = state.profiles.get(id)?;
            CardSpec {
                field: Some(FieldSpec {
                    placeholder: "Name",
                    initial: profile.name.clone(),
                }),
                confirm: Some("Rename"),
                ..base("Rename Profile".to_owned())
            }
        }
        Card::DeleteProfile(id) => {
            if id.is_personal() {
                return None;
            }
            let profile = state.profiles.get(id)?;
            CardSpec {
                detail: Some(DELETE_PROFILE.to_owned()),
                confirm: Some("Delete"),
                ..base(quoted(&profile.name))
            }
        }
    })
}

// ---- the card's view --------------------------------------------------------------------------------

/// What a card tells the foot.
#[derive(Debug, Clone, PartialEq)]
pub enum CardEvent {
    /// The person answered: run this, then close.
    Run(Command),
    /// Cancel, or Esc: close.
    Close,
    /// The footer link: show this card instead.
    Open(Card),
}

/// How wide a card would like to be, in points; the foot narrows it to the sidebar.
pub const CARD_W: f32 = 232.;
/// The cells of the icon grid: six columns of four rows in a card of full width (Search's grid).
const GRID_COLUMNS: usize = 6;
const CELL: f32 = 28.;
const CELL_GAP: f32 = 4.;
/// The padding around the grid.
const GRID_PAD: f32 = 10.;

/// `n` as an `f32` (a small count: exact).
fn f(n: usize) -> f32 {
    f32::from(u16::try_from(n).unwrap_or(u16::MAX))
}

/// How many columns the icon grid has in a card `card_w` points wide: six, or fewer where the
/// sidebar (and so the card) is narrower than six cells and their padding. At least one.
pub fn grid_columns(card_w: f32) -> usize {
    let room = if card_w.is_finite() {
        card_w - 2. * GRID_PAD
    } else {
        0.
    };
    let mut n = 1;
    while n < GRID_COLUMNS && f(n + 1) * CELL + f(n) * CELL_GAP <= room {
        n += 1;
    }
    n
}

/// The grid's width for `columns` columns: the cells and the gaps between them.
fn grid_w(columns: usize) -> f32 {
    f(columns) * CELL + f(columns.saturating_sub(1)) * CELL_GAP
}

const _: () = assert!(SPACE_ICONS.len() == GRID_COLUMNS * 4);
const _: () = assert!(6. * CELL + 5. * CELL_GAP + 2. * GRID_PAD <= CARD_W);

/// The card as a view (a form or a question), over a `Popover`'s panel.
pub struct CardView {
    spec: CardSpec,
    width: f32,
    input: Option<Entity<TextInput>>,
    icon: String,
    shared: bool,
    /// The icon grid is showing in place of the form (New Space's icon button).
    choosing: bool,
    /// What the card says about a name it would not take.
    note: Option<&'static str>,
    focus: FocusHandle,
    shown_at: Instant,
    _input: Option<Subscription>,
}

impl EventEmitter<CardEvent> for CardView {}

impl CardView {
    /// The card for `spec`, `width` points wide (the sidebar may be narrower than `CARD_W`), with
    /// the keyboard: in its name field, or on the card itself when it has no field (a question
    /// answers to Return and Esc).
    pub fn new(
        spec: CardSpec,
        width: f32,
        window: &mut Window,
        cx: &mut Context<CardView>,
    ) -> CardView {
        let inner = (width - 2. * pad_for(width) - 2.).max(80.);
        let (input, sub) = match &spec.field {
            Some(field) => {
                let (text, placeholder) = (field.initial.clone(), field.placeholder);
                let input =
                    cx.new(|cx| TextInput::new(text, false, placeholder, cx).width(px(inner)));
                let sub = cx.subscribe_in(&input, window, |this, _, e: &InputEvent, window, cx| {
                    trampoline::guard(|| this.on_input(*e, window, cx));
                });
                (Some(input), Some(sub))
            }
            None => (None, None),
        };
        let card = CardView {
            icon: spec.icon.clone().unwrap_or_default(),
            shared: spec.shared.unwrap_or(true),
            choosing: matches!(spec.card, Card::Icons(_)),
            spec,
            width,
            input,
            note: None,
            focus: cx.focus_handle(),
            shown_at: Instant::now(),
            _input: sub,
        };
        card.take_keyboard(window, cx);
        card
    }

    /// The keyboard goes to the name field, or to the card when it has none.
    fn take_keyboard(&self, window: &mut Window, cx: &mut Context<CardView>) {
        match &self.input {
            Some(input) if !self.choosing => {
                let focus = input.read(cx).focus_handle().clone();
                window.focus(&focus, cx);
            }
            _ => window.focus(&self.focus, cx),
        }
    }

    fn on_input(&mut self, e: InputEvent, window: &mut Window, cx: &mut Context<CardView>) {
        match e {
            InputEvent::Submit => self.confirm(window, cx),
            InputEvent::Cancel => cx.emit(CardEvent::Close),
            InputEvent::Next => {}
        }
    }

    /// The answer: the command, or the field takes the keyboard again (an empty name is not one).
    fn confirm(&mut self, window: &mut Window, cx: &mut Context<CardView>) {
        let name = self
            .input
            .as_ref()
            .map(|i| i.read(cx).text().to_owned())
            .unwrap_or_default();
        match command_for(&self.spec.card, &name, &self.icon, self.shared) {
            Ok(command) => cx.emit(CardEvent::Run(command)),
            Err(e) => {
                self.note = e.note();
                self.take_keyboard(window, cx);
                cx.notify();
            }
        }
    }

    /// An icon was clicked in the grid: the Icon card is answered; the New Space card takes it and
    /// shows its form again.
    fn chose_icon(&mut self, icon: &str, window: &mut Window, cx: &mut Context<CardView>) {
        icon.clone_into(&mut self.icon);
        if matches!(self.spec.card, Card::Icons(_)) {
            self.confirm(window, cx);
        } else {
            self.choosing = false;
            self.take_keyboard(window, cx);
            cx.notify();
        }
    }

    /// Esc closes the card, except from the grid of a form, which goes back to the form.
    fn escape(&mut self, window: &mut Window, cx: &mut Context<CardView>) {
        if self.choosing && !matches!(self.spec.card, Card::Icons(_)) {
            self.choosing = false;
            self.take_keyboard(window, cx);
            cx.notify();
        } else {
            cx.emit(CardEvent::Close);
        }
    }

    fn key_down(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<CardView>) {
        if e.keystroke.modifiers.modified() {
            return;
        }
        match e.keystroke.key.as_str() {
            "escape" => {
                self.escape(window, cx);
                cx.stop_propagation();
            }
            // A question has no field to take Return: it presses its default button.
            "enter" if self.input.is_none() && !matches!(self.spec.card, Card::Icons(_)) => {
                match default_button(&self.spec.card) {
                    Button::Cancel => cx.emit(CardEvent::Close),
                    Button::Confirm => self.confirm(window, cx),
                }
                cx.stop_propagation();
            }
            _ => {}
        }
    }

    /// A button of the card, acting on the mouse going up.
    fn pill(
        &self,
        id: &'static str,
        label: &'static str,
        button: Button,
        tone: Tone,
        theme: Theme,
        cx: &mut Context<CardView>,
    ) -> gpui::AnyElement {
        let (ink, edge, fill) = tone.colours(theme);
        let guard = button == Button::Confirm && self.spec.card.destructive();
        div()
            .id(id)
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .px(px(12.))
            .py(px(4.))
            .rounded(px(6.))
            .border_1()
            .border_color(edge)
            .text_color(ink)
            .when_some(fill, |d, fill| d.bg(fill))
            .hover(|s| s.bg(theme.tab_hover))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(guarded(
                    move |this: &mut CardView,
                          _: &MouseUpEvent,
                          window: &mut Window,
                          cx: &mut Context<CardView>| {
                        match button {
                            Button::Cancel => cx.emit(CardEvent::Close),
                            Button::Confirm => {
                                // A destructive confirm ignores a click that lands as the card
                                // appears.
                                if !guard || click_counts(this.shown_at, Instant::now()) {
                                    this.confirm(window, cx);
                                }
                            }
                        }
                    },
                )),
            )
            .child(label)
            .into_any_element()
    }

    /// The two-choice switch of New Space: Signed in, Signed out.
    fn switch(&self, theme: Theme, cx: &mut Context<CardView>) -> gpui::AnyElement {
        let option =
            |id: &'static str, label: &'static str, value: bool, cx: &mut Context<CardView>| {
                let on = self.shared == value;
                div()
                    .id(id)
                    .flex()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .h(px(24.))
                    .rounded(px(6.))
                    .when(on, |d| {
                        d.bg(theme.tab_selected)
                            .border_1()
                            .border_color(theme.rule)
                            .font_weight(FontWeight::MEDIUM)
                    })
                    .when(!on, |d| d.text_color(theme.ink_dim))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(guarded(
                            move |this: &mut CardView,
                                  _: &MouseDownEvent,
                                  _: &mut Window,
                                  cx: &mut Context<CardView>| {
                                this.shared = value;
                                cx.notify();
                            },
                        )),
                    )
                    .child(label)
            };
        div()
            .flex()
            .w_full()
            .p(px(2.))
            .gap(px(2.))
            .rounded(px(8.))
            .bg(theme.chrome)
            .child(option("signed-in", SIGNED_IN, true, cx))
            .child(option("signed-out", SIGNED_OUT, false, cx))
            .into_any_element()
    }

    /// The 6 by 4 grid of icons, the chosen one on a wash.
    fn grid(&self, theme: Theme, cx: &mut Context<CardView>) -> gpui::AnyElement {
        let cells = SPACE_ICONS.iter().enumerate().map(|(n, icon)| {
            let chosen = *icon == self.icon;
            let icon: &'static str = icon;
            div()
                .id(("icon-cell", n))
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .size(px(CELL))
                .rounded(px(7.))
                .text_size(px(15.))
                .when(chosen, |d| d.bg(theme.side_selected))
                .when(!chosen, |d| d.hover(|s| s.bg(theme.side_hover)))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(guarded(
                        move |this: &mut CardView,
                              _: &MouseDownEvent,
                              window: &mut Window,
                              cx: &mut Context<CardView>| {
                            this.chose_icon(icon, window, cx);
                        },
                    )),
                )
                .child(icon)
        });
        div()
            .flex()
            .flex_wrap()
            .w(px(grid_w(grid_columns(self.width))))
            .gap(px(CELL_GAP))
            .children(cells.collect::<Vec<_>>())
            .into_any_element()
    }
}

/// The padding around a card's content: a narrow sidebar gets a card with less of it.
fn pad_for(width: f32) -> f32 {
    if width >= 208. { 16. } else { 12. }
}

/// How a button looks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tone {
    /// An ordinary button.
    Plain,
    /// The one Return presses, when it is Create or Rename: filled.
    Filled,
    /// The one Return presses, when it is Cancel on a question: outlined in the accent.
    Default,
    /// Erases something: red.
    Danger,
}

impl Tone {
    /// Its ink, its edge, and its fill if it has one.
    fn colours(self, theme: Theme) -> (Rgba, Rgba, Option<Rgba>) {
        match self {
            Tone::Plain => (theme.ink, theme.rule, None),
            Tone::Filled => (gpui::rgb(0x00ff_ffff), theme.accent, Some(theme.accent)),
            Tone::Default => (theme.accent, theme.accent, None),
            Tone::Danger => (theme.warn, theme.warn, None),
        }
    }
}

impl Render for CardView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::for_appearance(window.appearance());
        let pad = pad_for(self.width);
        let root = div()
            .id("space-card")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(guarded(
                |this: &mut CardView,
                 e: &KeyDownEvent,
                 window: &mut Window,
                 cx: &mut Context<CardView>| this.key_down(e, window, cx),
            )))
            .flex()
            .flex_col()
            .items_center()
            .w_full()
            .min_h(px(0.))
            .overflow_y_scroll();
        // The Icon card, and the grid of New Space's icon button: the icons alone.
        if self.choosing {
            return root.p(px(GRID_PAD)).child(self.grid(theme, cx));
        }
        let destructive = self.spec.card.destructive();
        let mut body = root.gap(px(12.)).p(px(pad));
        if self.spec.card == Card::NewSpace {
            // The space's icon, a button for the grid of the others (they are not all laid out).
            body = body.child(
                div()
                    .id("pick-icon")
                    .flex()
                    .items_center()
                    .justify_center()
                    .w(px(44.))
                    .h(px(40.))
                    .rounded(px(10.))
                    .text_size(px(20.))
                    .hover(|s| s.bg(theme.side_hover))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(guarded(
                            |this: &mut CardView,
                             _: &MouseDownEvent,
                             _: &mut Window,
                             cx: &mut Context<CardView>| {
                                this.choosing = true;
                                cx.notify();
                            },
                        )),
                    )
                    .child(self.icon.clone()),
            );
        }
        let mut words = div()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(4.))
            .w_full()
            .text_center()
            .child(
                div()
                    .text_size(px(13.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.ink)
                    .child(self.spec.title.clone()),
            );
        if let Some(detail) = &self.spec.detail {
            words = words.child(
                div()
                    .text_size(px(11.))
                    .text_color(theme.ink_dim)
                    .child(detail.clone()),
            );
        }
        body = body.child(words);
        if let Some(input) = &self.input {
            body = body.child(input.clone());
            if let Some(note) = self.note {
                body = body.child(div().text_size(px(11.)).text_color(theme.warn).child(note));
            }
        }
        if self.spec.shared.is_some() {
            body = body.child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(6.))
                    .w_full()
                    .child(self.switch(theme, cx))
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_center()
                            .text_color(theme.ink_dim)
                            .child(if self.shared {
                                SIGNED_IN_CAPTION
                            } else {
                                SIGNED_OUT_CAPTION
                            }),
                    ),
            );
        }
        // The default button is the one Return presses: a question's is Cancel.
        let cancel_tone = if default_button(&self.spec.card) == Button::Cancel {
            Tone::Default
        } else {
            Tone::Plain
        };
        let confirm_tone = if destructive {
            Tone::Danger
        } else {
            Tone::Filled
        };
        let mut buttons = div()
            .flex()
            .items_center()
            .justify_center()
            .gap(px(8.))
            .child(self.pill(
                "card-cancel",
                "Cancel",
                Button::Cancel,
                cancel_tone,
                theme,
                cx,
            ));
        if let Some(label) = self.spec.confirm {
            buttons = buttons.child(self.pill(
                "card-confirm",
                label,
                Button::Confirm,
                confirm_tone,
                theme,
                cx,
            ));
        }
        body = body.child(buttons);
        if let Some((label, card)) = self.spec.link.clone() {
            body = body.child(
                div()
                    .id("card-link")
                    .px(px(6.))
                    .py(px(2.))
                    .rounded(px(5.))
                    .text_size(px(11.))
                    .text_color(theme.ink_dim)
                    .hover(|s| s.bg(theme.side_hover).text_color(theme.ink))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(guarded(
                            move |_: &mut CardView,
                                  _: &MouseDownEvent,
                                  _: &mut Window,
                                  cx: &mut Context<CardView>| {
                                cx.emit(CardEvent::Open(card.clone()));
                            },
                        )),
                    )
                    .child(label),
            );
        }
        body
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use emblem_domain::{Profile, Profiles, Space, Spaces};

    fn space(id: u64, name: &str, icon: &str, shares: bool) -> Space {
        Space {
            id: SpaceId::from_raw(id),
            name: name.to_owned(),
            icon: icon.to_owned(),
            shares_sign_ins: shares,
        }
    }

    /// Personal (1), Work (2, shares), Banking (3, signed out); `current` is entered.
    fn state(current: u64, profiles: &[(&str, &str)]) -> BrowserState {
        let list: Vec<Profile> = profiles
            .iter()
            .map(|(id, name)| Profile {
                id: ProfileId::parse(id).unwrap(),
                name: (*name).to_owned(),
            })
            .collect();
        BrowserState {
            spaces: Spaces::from_parts(
                vec![
                    space(1, "Personal", "🏠", true),
                    space(2, "Work", "💼", true),
                    space(3, "Banking", "🏢", false),
                ],
                SpaceId::from_raw(current),
            ),
            profiles: Profiles::from_parts(list, ProfileId::personal()),
            ..BrowserState::default()
        }
    }

    fn labels(rows: &[Row<Action>]) -> Vec<String> {
        rows.iter().map(|r| r.label.clone()).collect()
    }

    fn actions(rows: &[Row<Action>]) -> Vec<Action> {
        rows.iter().filter_map(|r| r.action.clone()).collect()
    }

    #[test]
    fn a_spaces_menu_says_how_it_signs_in_and_names_it() {
        let st = state(1, &[]);
        let work = space_menu(&st, SpaceId::from_raw(2));
        assert_eq!(work[0].label, "Signed in");
        assert!(!work[0].selectable());
        let banking = space_menu(&st, SpaceId::from_raw(3));
        assert_eq!(banking[0].label, "Signed out");
        assert!(labels(&work).contains(&"Rename \u{201c}Work\u{201d}\u{2026}".to_owned()));
        assert!(labels(&banking).contains(&"Delete \u{201c}Banking\u{201d}\u{2026}".to_owned()));
        // The Icon row opens the grid and says so with a chevron.
        let icon = work.iter().find(|r| r.label == "Icon").unwrap();
        assert!(icon.more);
        assert_eq!(
            icon.action,
            Some(Action::Open(Card::Icons(SpaceId::from_raw(2))))
        );
    }

    #[test]
    fn move_left_and_right_only_where_there_is_room() {
        let st = state(1, &[]);
        let at = |id: u64| labels(&space_menu(&st, SpaceId::from_raw(id)));
        // The first has nobody to its left, the last nobody to its right.
        assert!(!at(1).contains(&"Move Left".to_owned()));
        assert!(at(1).contains(&"Move Right".to_owned()));
        assert!(at(2).contains(&"Move Left".to_owned()));
        assert!(at(2).contains(&"Move Right".to_owned()));
        assert!(at(3).contains(&"Move Left".to_owned()));
        assert!(!at(3).contains(&"Move Right".to_owned()));
        // They ask for the neighbouring position.
        let work = actions(&space_menu(&st, SpaceId::from_raw(2)));
        assert!(work.contains(&Action::Move {
            space: SpaceId::from_raw(2),
            to: 0
        }));
        assert!(work.contains(&Action::Move {
            space: SpaceId::from_raw(2),
            to: 2
        }));
        // A single space has no room either way.
        let one = BrowserState::default();
        let menu = labels(&space_menu(&one, SpaceId::FIRST));
        assert!(!menu.contains(&"Move Left".to_owned()));
        assert!(!menu.contains(&"Move Right".to_owned()));
    }

    #[test]
    fn the_first_space_cannot_be_deleted_from_its_menu() {
        let st = state(1, &[]);
        let personal = labels(&space_menu(&st, SpaceId::FIRST));
        assert!(
            !personal.iter().any(|l| l.starts_with("Delete")),
            "{personal:?}"
        );
        let work = labels(&space_menu(&st, SpaceId::from_raw(2)));
        assert!(work.iter().any(|l| l.starts_with("Delete")));
        // A space that is gone has no menu.
        assert!(space_menu(&st, SpaceId::from_raw(9)).is_empty());
    }

    #[test]
    fn new_profile_is_in_a_spaces_menu_only_while_there_is_one_profile() {
        let one = state(1, &[]);
        let two = state(1, &[("personal", "Personal"), ("p2", "Work")]);
        let has = |st: &BrowserState| {
            labels(&space_menu(st, SpaceId::from_raw(2)))
                .contains(&"New Profile\u{2026}".to_owned())
        };
        assert!(has(&one), "the badge is hidden with one profile");
        assert!(!has(&two), "the badge has it");
    }

    #[test]
    fn the_profile_menu_checks_the_current_one_and_offers_rename_and_delete_off_personal() {
        let st = state(1, &[("personal", "Personal"), ("p2", "Work")]);
        let menu = profile_menu(&st);
        let names = labels(&menu);
        assert_eq!(names[0], "Personal");
        assert_eq!(names[1], "Work");
        assert!(menu[0].checked && !menu[1].checked);
        assert!(names.contains(&"New Profile\u{2026}".to_owned()));
        assert!(names.contains(&"Rename Profile\u{2026}".to_owned()));
        // On Personal it cannot be deleted.
        assert!(!names.contains(&"Delete Profile\u{2026}".to_owned()));
        // Switching names the profile.
        assert_eq!(
            menu[1].action,
            Some(Action::SwitchProfile(ProfileId::parse("p2").unwrap()))
        );
        // On another profile it can.
        let mut on_work = st.clone();
        on_work.profiles = Profiles::from_parts(
            on_work.profiles.list().to_vec(),
            ProfileId::parse("p2").unwrap(),
        );
        let menu = profile_menu(&on_work);
        assert!(menu[1].checked && !menu[0].checked);
        assert!(labels(&menu).contains(&"Delete Profile\u{2026}".to_owned()));
        assert!(actions(&menu).contains(&Action::Open(Card::DeleteProfile(
            ProfileId::parse("p2").unwrap()
        ))));
    }

    #[test]
    fn the_overflow_menu_lists_the_rest_and_checks_the_current_space() {
        let st = state(3, &[]);
        let rest = [SpaceId::from_raw(2), SpaceId::from_raw(3)];
        let menu = overflow_menu(&st, &rest);
        assert_eq!(labels(&menu), ["💼  Work", "🏢  Banking"]);
        assert!(!menu[0].checked && menu[1].checked);
        assert_eq!(
            actions(&menu),
            [
                Action::Enter(SpaceId::from_raw(2)),
                Action::Enter(SpaceId::from_raw(3))
            ]
        );
        // A space that went is left out.
        assert_eq!(overflow_menu(&st, &[SpaceId::from_raw(9)]).len(), 0);
    }

    #[test]
    fn the_new_space_card_says_what_search_says() {
        let st = state(1, &[]);
        let spec = spec(&Card::NewSpace, &st).unwrap();
        assert_eq!(spec.title, "New space");
        assert_eq!(spec.detail.as_deref(), Some("Its own tabs."));
        let field = spec.field.unwrap();
        assert_eq!((field.placeholder, field.initial.as_str()), ("Name", ""));
        assert_eq!(spec.shared, Some(true));
        assert_eq!(spec.confirm, Some("Create"));
        // The icon is the first of the palette not already in use: the home's 🏠, 💼 and 🏢 are.
        assert_eq!(spec.icon.as_deref(), Some("💻"));
        assert_eq!(SIGNED_IN, "Signed in");
        assert_eq!(SIGNED_OUT, "Signed out");
        assert_eq!(
            SIGNED_IN_CAPTION,
            "Signed in wherever your other spaces are."
        );
        assert_eq!(
            SIGNED_OUT_CAPTION,
            "Its own cookies and sign-ins, starting from none."
        );
    }

    #[test]
    fn the_new_space_card_links_to_new_profile_only_while_there_is_one_profile() {
        let one = state(1, &[]);
        let two = state(1, &[("personal", "Personal"), ("p2", "Work")]);
        assert_eq!(
            spec(&Card::NewSpace, &one).unwrap().link,
            Some(("New profile\u{2026}", Card::NewProfile))
        );
        assert_eq!(spec(&Card::NewSpace, &two).unwrap().link, None);
    }

    /// The delete texts are TRUE: a signed-out space erases its cookies and sign-ins, a space that
    /// shares them erases nothing, and the card says which.
    #[test]
    fn the_delete_card_says_exactly_what_is_erased() {
        let st = state(1, &[]);
        let signed_out = spec(&Card::DeleteSpace(SpaceId::from_raw(3)), &st).unwrap();
        assert_eq!(signed_out.title, "Delete \u{201c}Banking\u{201d}?");
        assert_eq!(
            signed_out.detail.as_deref(),
            Some(
                "Its tabs close, and its cookies and sign-ins are erased from this Mac. History and bookmarks stay."
            )
        );
        let shared = spec(&Card::DeleteSpace(SpaceId::from_raw(2)), &st).unwrap();
        assert_eq!(
            shared.detail.as_deref(),
            Some(
                "Its tabs close. Nothing else is erased: it shares sign-ins with your other spaces."
            )
        );
        // The shared text claims no erase of cookies or sign-ins, and the signed-out one does.
        assert!(!shared.detail.unwrap().contains("cookies"));
        assert!(DELETE_SIGNED_OUT.contains("cookies and sign-ins are erased"));
        assert_eq!(signed_out.confirm, Some("Delete"));
        // The first space has no delete card.
        assert_eq!(spec(&Card::DeleteSpace(SpaceId::FIRST), &st), None);
    }

    #[test]
    fn the_profile_cards_say_what_search_says() {
        let st = state(1, &[("personal", "Personal"), ("p2", "Work")]);
        let new = spec(&Card::NewProfile, &st).unwrap();
        assert_eq!(new.title, "New Profile");
        assert_eq!(
            new.detail.as_deref(),
            Some("A separate set of spaces with its own sign-ins, history and bookmarks.")
        );
        assert_eq!(new.field.unwrap().placeholder, "Work");
        let p2 = ProfileId::parse("p2").unwrap();
        let delete = spec(&Card::DeleteProfile(p2.clone()), &st).unwrap();
        assert_eq!(delete.title, "Delete \u{201c}Work\u{201d}?");
        assert_eq!(
            delete.detail.as_deref(),
            Some(
                "Its spaces go with their tabs and pins, and its cookies, sign-ins, history and bookmarks are erased from this Mac."
            )
        );
        // Personal cannot be deleted, and a profile that is gone has no card.
        assert_eq!(spec(&Card::DeleteProfile(ProfileId::personal()), &st), None);
        assert_eq!(
            spec(&Card::RenameProfile(ProfileId::parse("p9").unwrap()), &st),
            None
        );
        let rename = spec(&Card::RenameProfile(p2), &st).unwrap();
        assert_eq!(rename.field.unwrap().initial, "Work");
    }

    #[test]
    fn rename_and_icon_cards_start_from_what_the_space_has() {
        let st = state(1, &[]);
        let rename = spec(&Card::RenameSpace(SpaceId::from_raw(2)), &st).unwrap();
        assert_eq!(rename.field.unwrap().initial, "Work");
        assert_eq!(rename.confirm, Some("Rename"));
        let icons = spec(&Card::Icons(SpaceId::from_raw(2)), &st).unwrap();
        assert_eq!(icons.icon.as_deref(), Some("💼"));
        assert_eq!(icons.confirm, None);
        assert_eq!(spec(&Card::RenameSpace(SpaceId::from_raw(9)), &st), None);
    }

    #[test]
    fn each_answer_runs_the_command_of_the_contract() {
        let work = SpaceId::from_raw(2);
        let p2 = ProfileId::parse("p2").unwrap();
        let run = |card: &Card, name: &str, icon: &str, shared: bool| {
            command_for(card, name, icon, shared).unwrap()
        };
        assert_eq!(
            run(&Card::NewSpace, "  Reading ", "📚", false),
            Command::new(
                "space.new",
                json!({ "name": "Reading", "icon": "📚", "sharesSignIns": false })
            )
        );
        assert_eq!(
            run(&Card::RenameSpace(work), "Job", "", true),
            Command::new("space.rename", json!({ "space": 2, "name": "Job" }))
        );
        assert_eq!(
            run(&Card::Icons(work), "", "🎮", true),
            Command::new("space.setIcon", json!({ "space": 2, "icon": "🎮" }))
        );
        assert_eq!(
            run(&Card::DeleteSpace(work), "", "", true),
            Command::new("space.delete", json!({ "space": 2 }))
        );
        assert_eq!(
            run(&Card::NewProfile, "Work", "", true),
            Command::new("profile.new", json!({ "name": "Work" }))
        );
        assert_eq!(
            run(&Card::RenameProfile(p2.clone()), "Jobs", "", true),
            Command::new("profile.rename", json!({ "profile": "p2", "name": "Jobs" }))
        );
        assert_eq!(
            run(&Card::DeleteProfile(p2.clone()), "", "", true),
            Command::new("profile.delete", json!({ "profile": "p2" }))
        );
        // The menu's own actions.
        assert_eq!(
            enter(work),
            Command::new("space.enter", json!({ "space": 2 }))
        );
        assert_eq!(
            Action::Enter(work).command(),
            Some(Command::new("space.enter", json!({ "space": 2 })))
        );
        assert_eq!(
            Action::Move { space: work, to: 0 }.command(),
            Some(Command::new("space.move", json!({ "space": 2, "to": 0 })))
        );
        assert_eq!(
            Action::SwitchProfile(p2).command(),
            Some(Command::new("profile.switch", json!({ "profile": "p2" })))
        );
        assert_eq!(Action::Open(Card::NewSpace).command(), None);
    }

    #[test]
    fn an_empty_name_is_no_answer_and_a_bad_one_says_why() {
        for card in [
            Card::NewSpace,
            Card::NewProfile,
            Card::RenameSpace(SpaceId::FIRST),
        ] {
            assert_eq!(command_for(&card, "", "🏠", true), Err(FormError::Empty));
            assert_eq!(
                command_for(&card, " \t ", "🏠", true),
                Err(FormError::Empty)
            );
            let long = "x".repeat(41);
            assert_eq!(
                command_for(&card, &long, "🏠", true),
                Err(FormError::Invalid)
            );
            assert_eq!(
                command_for(&card, "a\u{7}b", "🏠", true),
                Err(FormError::Invalid)
            );
            assert!(command_for(&card, &"x".repeat(40), "🏠", true).is_ok());
        }
        assert_eq!(FormError::Empty.note(), None);
        assert_eq!(FormError::Invalid.note(), Some("Up to 40 characters."));
        // A question needs no name.
        assert!(command_for(&Card::DeleteSpace(SpaceId::from_raw(2)), "", "", true).is_ok());
    }

    fn every_card() -> Vec<Card> {
        let p2 = ProfileId::parse("p2").unwrap();
        vec![
            Card::NewSpace,
            Card::RenameSpace(SpaceId::from_raw(2)),
            Card::Icons(SpaceId::from_raw(2)),
            Card::DeleteSpace(SpaceId::from_raw(2)),
            Card::NewProfile,
            Card::RenameProfile(p2.clone()),
            Card::DeleteProfile(p2),
        ]
    }

    #[test]
    fn every_destructive_card_defaults_to_cancel() {
        let mut destructive = 0;
        for card in every_card() {
            if card.destructive() {
                destructive += 1;
                assert_eq!(default_button(&card), Button::Cancel, "{card:?}");
            }
        }
        assert_eq!(destructive, 2, "the two deletes, and nothing else");
        // The cards that only ask for a name press Create or Rename.
        assert_eq!(default_button(&Card::NewSpace), Button::Confirm);
        assert_eq!(default_button(&Card::NewProfile), Button::Confirm);
    }

    /// Source-level: the table `default_button` and the list `destructive` agree with the cards
    /// that ask for a delete. A new `Delete…` card that is left out of `default_button`'s Cancel
    /// arms (or that is not `destructive`) fails here, whatever the behavioural test above lists.
    #[test]
    fn the_source_defaults_every_delete_card_to_cancel() {
        let source = include_str!("space_forms.rs");
        let enum_body = between(source, "pub enum Card {", "\n}");
        let deletes: Vec<&str> = enum_body
            .lines()
            .map(str::trim)
            .filter(|l| l.starts_with("Delete"))
            .map(|l| l.split('(').next().unwrap_or(l))
            .collect();
        assert_eq!(deletes, ["DeleteSpace", "DeleteProfile"], "{enum_body}");
        let table = between(source, "pub const fn default_button", "\n}");
        let destructive = between(source, "pub const fn destructive", "\n    }");
        for name in &deletes {
            let arm = format!("Card::{name}(_) =>");
            let line = table
                .lines()
                .find(|l| l.trim().starts_with(&arm))
                .unwrap_or_else(|| panic!("default_button has no arm for {name}"));
            assert!(
                line.contains("Button::Cancel"),
                "default_button: {name} does not default to Cancel: {line}"
            );
            assert!(
                destructive.contains(&format!("Card::{name}(_)")),
                "destructive() does not list {name}"
            );
        }
        // And no other card is called destructive.
        assert_eq!(destructive.matches("Card::").count(), 7, "{destructive}");
    }

    /// The text of `source` from the first `start` to the next `end` after it.
    fn between<'a>(source: &'a str, start: &str, end: &str) -> &'a str {
        let from = source.find(start).unwrap_or(0);
        let rest = &source[from..];
        let to = rest.find(end).unwrap_or(rest.len());
        &rest[..to]
    }

    /// The icon grid is the palette: six to a row, four rows, in a card of the width the foot
    /// gives it; where the sidebar is narrower the grid has fewer columns instead of being cut off.
    #[test]
    fn the_icon_grid_is_the_palette_in_six_columns_and_fewer_in_a_narrow_card() {
        assert_eq!(SPACE_ICONS.len(), GRID_COLUMNS * 4);
        assert_eq!(grid_w(6), 6. * 28. + 5. * 4.);
        // The card at 240 and wider: six columns. At the narrowest sidebar (180 points) the card
        // is 164 wide: four.
        assert_eq!(grid_columns(CARD_W), 6);
        assert_eq!(grid_columns(224.), 6);
        assert_eq!(grid_columns(164.), 4);
        assert_eq!(grid_columns(120.), 3);
        assert_eq!(grid_columns(0.), 1);
        assert_eq!(grid_columns(f32::NAN), 1);
        // Whatever the card's width, the grid with its padding fits it (down to a single column).
        for w in 100..=420 {
            let w = f32::from(u16::try_from(w).unwrap());
            let columns = grid_columns(w);
            assert!(
                grid_w(columns) + 2. * GRID_PAD <= w.max(CELL + 2. * GRID_PAD),
                "{w}"
            );
        }
    }

    #[test]
    fn a_narrow_card_has_less_padding() {
        assert_eq!(pad_for(232.), 16.);
        assert_eq!(pad_for(208.), 16.);
        assert_eq!(pad_for(164.), 12.);
    }
}
