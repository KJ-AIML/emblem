//! The menus and the cards of the sidebar's foot: what they say (the words are Search's, adapted),
//! which command each answer runs, and the card's view.
//!
//! The pure part comes first and is tested without a window:
//! - `profile_menu` builds the rows of the new-tab page's chip menu (the profiles, New Profile…,
//!   Rename Profile…, Delete Profile…) from the state; the space menu's rows are `space_menu.rs`;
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

use crate::platform::sys::trampoline;
use emblem_domain::BrowserState;
use emblem_domain::spaces::{MAX_NAME_CHARS, SPACE_ACCENT_NAMES, SPACE_ICONS, clean_name};
use emblem_primitives::{ProfileId, SpaceId};
use gpui::{
    Context, Entity, EventEmitter, FocusHandle, FontWeight, KeyDownEvent, MouseButton,
    MouseDownEvent, MouseUpEvent, Rgba, ScrollHandle, Subscription, Window, div, prelude::*, px,
};
use serde_json::{Value, json};

use crate::menu::CardKind;
use crate::ui::dialog_banner::click_counts;
use crate::ui::guarded;
use crate::ui::popover::Row;
use crate::ui::tab_row::{Look, tints};
use crate::ui::text_input::{InputEvent, TextInput};
use crate::ui::theme::{Theme, accent_swatch};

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
/// What else making a profile does (P5 review L5): the engine enters it, and leaving the profile
/// stops the downloads it had running.
pub const NEW_PROFILE_SWITCHES: &str =
    "Emblem switches to the new profile and stops running downloads.";
/// The footer link of the New Space card while there is one profile: the way to a second one from the
/// card (the space menu's Profile section has the same entry).
pub const NEW_PROFILE_LINK: &str = "New profile\u{2026}";
/// What a profile's delete card says happens to the person's place: the engine enters Personal (or
/// the first profile) and stops the downloads the deleted profile had running (P5 review L5).
pub fn delete_profile_switches(to: &str) -> String {
    format!("Emblem switches to {to} and stops running downloads.")
}
/// The most spaces a profile may have, as the engine counts them (`MAX_SPACES` in
/// `emblem-engine`'s `cmds/spaces.rs`, private to that crate: `the_limits_are_told_with_their_numbers`
/// in `notice.rs` makes the real engine refuse the 33rd, so the two cannot drift apart).
pub const SPACE_CAP: usize = 32;
/// The most profiles there may be (the engine's own constant).
pub const PROFILE_CAP: usize = emblem_engine::cmds::MAX_PROFILES;

/// What a refused 33rd space says (P5 review M2): the number, and what to do.
pub fn spaces_full() -> String {
    format!("You have {SPACE_CAP} spaces. Delete one to make another.")
}

/// What a refused 17th profile says.
pub fn profiles_full() -> String {
    format!("You have {PROFILE_CAP} profiles. Delete one to make another.")
}

/// Is there no room for another space? Then no card for one is offered.
pub fn at_space_cap(state: &BrowserState) -> bool {
    state.spaces.list().len() >= SPACE_CAP
}

/// Is there no room for another profile?
pub fn at_profile_cap(state: &BrowserState) -> bool {
    state.profiles.list().len() >= PROFILE_CAP
}

/// The most characters a name may have (`emblem_domain::spaces::MAX_NAME_CHARS`), as the card says it.
const TOO_LONG: &str = "Up to 40 characters.";
/// What a name with nothing in it, or nothing visible, is told (P5 review L4).
const EMPTY: &str = "Give it a name.";
/// What a name with a control character (a tab, a bell) is told.
const BAD_CHAR: &str = "No tabs or other control characters.";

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
    /// The colour of a space: the row of eight swatches (P6). Opened from a space's menu
    /// (`Action::Open(Card::SpaceColour(space))`); its answer is `space.setAccent`.
    SpaceColour(SpaceId),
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
            | Card::SpaceColour(_)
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
        Card::SpaceColour(_) => Button::Confirm,
    }
}

/// What Return does on a card: the button it presses, or `None` when the card's own field takes
/// Return (a name card submits through the field) or the card is the icon grid (a click answers).
/// A question has no field, so Return presses its default button: **Cancel** for a delete.
pub fn return_answer(card: &Card, has_field: bool) -> Option<Button> {
    if has_field || matches!(card, Card::Icons(_)) {
        None
    } else {
        Some(default_button(card))
    }
}

// ---- the keyboard on a card (P5 review M3) -------------------------------------------------------

/// What a card's keyboard can rest on. Tab and Shift-Tab walk them in the order of `controls`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Control {
    /// The name field (the text input has the keyboard itself).
    Name,
    /// New Space's icon button: opens the grid.
    Icon,
    /// The row of eight colour swatches (New Space, Rename, the Colour card): one stop, whatever the
    /// number of swatches; Left and Right step along it, Space and Return go to the next.
    Colour,
    /// New Space's Signed in / Signed out switch.
    Switch,
    Cancel,
    /// Create, Rename or Delete.
    Confirm,
}

/// The controls of `card` in Tab order: the name field, the icon button, the colour row, the sign-in
/// switch, Cancel, and the confirm button (Create, Rename, Delete, Set). A question (a delete) has the last two
/// only; the icon grid has none (a click answers, Esc leaves). `confirm_enabled` is false while the
/// name would be refused: a button that cannot be pressed is not stopped on.
pub fn controls(card: &Card, confirm_enabled: bool) -> Vec<Control> {
    let mut order = match card {
        Card::NewSpace => vec![
            Control::Name,
            Control::Icon,
            Control::Colour,
            Control::Switch,
        ],
        Card::RenameSpace(_) => vec![Control::Name, Control::Colour],
        Card::NewProfile | Card::RenameProfile(_) => vec![Control::Name],
        Card::SpaceColour(_) => vec![Control::Colour],
        Card::DeleteSpace(_) | Card::DeleteProfile(_) => Vec::new(),
        Card::Icons(_) => return Vec::new(),
    };
    order.push(Control::Cancel);
    if confirm_enabled {
        order.push(Control::Confirm);
    }
    order
}

/// Where the keyboard is when the card opens: in the name field when it has one, on the colour row
/// for the Colour card; on no control for a question, so that Return is the default button (Cancel
/// for a delete) until a Tab moves it.
pub fn first_focus(card: &Card) -> Option<Control> {
    controls(card, true)
        .first()
        .copied()
        .filter(|c| matches!(c, Control::Name | Control::Colour))
}

/// The control after (or, `back`, before) `from` in `order`, wrapping round. With none focused,
/// forwards goes to the first and backwards to the last. `None` when there is nothing to stop on.
pub fn tab_to(order: &[Control], from: Option<Control>, back: bool) -> Option<Control> {
    let n = order.len();
    if n == 0 {
        return None;
    }
    let at = from.and_then(|c| order.iter().position(|o| *o == c));
    let to = match (at, back) {
        (None, false) => 0,
        (None, true) => n - 1,
        (Some(i), false) => (i + 1) % n,
        (Some(i), true) => (i + n - 1) % n,
    };
    order.get(to).copied()
}

/// Which child of a card's body (the element that scrolls) `control` is drawn in, for a card that
/// has a name field, a colour row and a sign-in switch or not (`has_*`; `CardSpec`): the scroll area
/// knows a child by its index, so Tab can scroll the control that has the keyboard into view (P6
/// review L8: New Space is taller than a 360 pt window allows). The children, in order: New Space's
/// icon button, the words, the name field (with its note: one child), the colour row, the switch,
/// the buttons (Cancel and the confirm button share the child), the link. `None` for a control the
/// card does not have.
pub fn body_child(
    card: &Card,
    has_field: bool,
    has_colour: bool,
    has_switch: bool,
    control: Control,
) -> Option<usize> {
    let icon = usize::from(*card == Card::NewSpace);
    let words = icon;
    let field = words + 1;
    let colour = field + usize::from(has_field);
    let switch = colour + usize::from(has_colour);
    let buttons = switch + usize::from(has_switch);
    match control {
        Control::Icon => (icon == 1).then_some(0),
        Control::Name => has_field.then_some(field),
        Control::Colour => has_colour.then_some(colour),
        Control::Switch => has_switch.then_some(switch),
        Control::Cancel | Control::Confirm => Some(buttons),
    }
}

/// The child Tab scrolls into view for `control`: its own (`body_child`), and for the buttons the
/// footer link under them when the card has one, so that the keyboard ring around a button (it takes
/// no room: 2 pt outside it) is not cut by the card's edge and the link is not left out of sight.
pub fn scroll_child(
    card: &Card,
    has_field: bool,
    has_colour: bool,
    has_switch: bool,
    has_link: bool,
    control: Control,
) -> Option<usize> {
    let child = body_child(card, has_field, has_colour, has_switch, control)?;
    let buttons = matches!(control, Control::Cancel | Control::Confirm);
    Some(child + usize::from(buttons && has_link))
}

/// What a key does on a card, for the control that has the keyboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Act {
    /// Not the card's: the key goes on (a space typed in the name field, a letter).
    Pass,
    /// Esc: closes the card (or leaves the icon grid).
    Escape,
    /// Tab (`back`: Shift-Tab): the next control.
    Tab { back: bool },
    /// A button of the card is pressed.
    Press(Button),
    /// The icon button: show the grid.
    OpenIcons,
    /// The switch: the other choice.
    Toggle,
    /// The switch: this choice (Left is Signed in, Right is Signed out).
    Choose { shared: bool },
    /// The colour row: move the choice along the swatches.
    Colour(Step),
}

/// How a key moves the colour row's choice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// Left: the swatch before, and none past the first.
    Back,
    /// Right: the swatch after, and none past the last.
    Forward,
    /// Space or Return: the next swatch, and the first after the last.
    Cycle,
}

/// The last accent index (`SPACE_ACCENT_NAMES` has eight).
const LAST_ACCENT: u8 = 7;
const _: () = assert!(SPACE_ACCENT_NAMES.len() == 8);

/// The accent after `step` from `accent` (0 to 7; one above 7 is taken as 7).
pub const fn stepped_accent(accent: u8, step: Step) -> u8 {
    let accent = if accent > LAST_ACCENT {
        LAST_ACCENT
    } else {
        accent
    };
    match step {
        Step::Back => accent.saturating_sub(1),
        Step::Forward if accent < LAST_ACCENT => accent.saturating_add(1),
        Step::Forward => LAST_ACCENT,
        Step::Cycle if accent < LAST_ACCENT => accent.saturating_add(1),
        Step::Cycle => 0,
    }
}

/// What `key` (GPUI's name for it, `shift` held) does on `card` when the keyboard is on `at`.
/// Return and Space press the focused control (on the colour row they go to the next swatch, but
/// Return on the Colour card's own row sets the colour); **Return with no control focused presses the
/// card's default button, which is Cancel for a delete** (`return_answer`), and Space then does
/// nothing. In the name field both are the field's own (Return submits, Space types), so the card
/// never takes them there. A disabled Create is not pressed.
pub fn key_act(
    card: &Card,
    at: Option<Control>,
    key: &str,
    shift: bool,
    confirm_enabled: bool,
) -> Act {
    let press = |c: Control| match c {
        Control::Name => Act::Pass,
        Control::Icon => Act::OpenIcons,
        Control::Switch => Act::Toggle,
        Control::Colour => Act::Colour(Step::Cycle),
        Control::Cancel => Act::Press(Button::Cancel),
        Control::Confirm if confirm_enabled => Act::Press(Button::Confirm),
        Control::Confirm => Act::Pass,
    };
    match key {
        "escape" => Act::Escape,
        "tab" => Act::Tab { back: shift },
        // The Colour card is only its row and two buttons, and opens on the row: Return there sets the
        // colour shown (Space goes to the next swatch).
        "enter" if at == Some(Control::Colour) && matches!(card, Card::SpaceColour(_)) => {
            Act::Press(Button::Confirm)
        }
        "enter" => match at {
            Some(c) => press(c),
            None => match return_answer(card, has_field(card)) {
                Some(Button::Confirm) if !confirm_enabled => Act::Pass,
                Some(button) => Act::Press(button),
                None => Act::Pass,
            },
        },
        "space" => at.map_or(Act::Pass, press),
        "left" | "right" if at == Some(Control::Switch) => Act::Choose {
            shared: key == "left",
        },
        "left" if at == Some(Control::Colour) => Act::Colour(Step::Back),
        "right" if at == Some(Control::Colour) => Act::Colour(Step::Forward),
        _ => Act::Pass,
    }
}

/// Does `card` have a name field?
pub const fn has_field(card: &Card) -> bool {
    matches!(
        card,
        Card::NewSpace | Card::RenameSpace(_) | Card::NewProfile | Card::RenameProfile(_)
    )
}

/// Does a press of `button` at `now` count, on a card that appeared at `shown_at`? A destructive
/// confirm ignores clicks for `CLICK_GUARD` (a click that lands as the card appears is not an
/// answer); every other button always counts.
pub fn confirm_counts(card: &Card, button: Button, shown_at: Instant, now: Instant) -> bool {
    !(button == Button::Confirm && card.destructive()) || click_counts(shown_at, now)
}

/// Does the release over `released` count? Only when the press began on that same button: a
/// press that began elsewhere (a menu row picked on mouse-down, the card appearing under the held
/// pointer) and ends over a button is not a click on it.
pub fn release_counts(pressed: Option<Button>, released: Button) -> bool {
    pressed == Some(released)
}

/// Where the press on one of the card's buttons began, until its release. Only a release over the
/// button the press began on is a click (`release_counts`); and a press that was aborted must not
/// outlive its gesture (P6 review L10, a P5 hole): any press that is not on a button forgets it
/// (`down_elsewhere`, heard at the card's root before a button's own handler), and so does a release
/// off the button (`up_outside`: the pointer left it). Otherwise a press on Delete dragged off and
/// released elsewhere would leave `Confirm` behind for a LATER press on the title, dragged onto
/// Delete, to count as a click on it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PressOrigin(Option<Button>);

impl PressOrigin {
    /// A press went down on `button`.
    pub fn down_on(&mut self, button: Button) {
        self.0 = Some(button);
    }

    /// A press went down on anything else of the card (or its padding).
    pub fn down_elsewhere(&mut self) {
        self.0 = None;
    }

    /// A release that was NOT over `button` (GPUI tells every button the release is not over, one
    /// by one, before it tells the button that is under the pointer). It forgets the press only
    /// when the press began on THIS `button`: the pointer left it. A release over Cancel is "outside"
    /// for Delete too, and Delete must not erase the press that began on Cancel; it did, and then no
    /// click on either button ever counted (only the keyboard answered a card).
    pub fn up_outside(&mut self, button: Button) {
        if self.0 == Some(button) {
            self.0 = None;
        }
    }

    /// A release over `button`: does it count? It takes the origin either way.
    pub fn up_on(&mut self, button: Button) -> bool {
        release_counts(self.0.take(), button)
    }
}

/// Does a press on a cell of the icon grid pick it? Not the second press of a double click: the
/// first press picked the row (or the button) that opened the grid under the pointer, and the
/// second must not land on a cell and choose an icon nobody looked at.
pub const fn cell_press_counts(click_count: usize) -> bool {
    click_count < 2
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
    /// More than 40 characters.
    TooLong,
    /// A control character in the name (a pasted tab).
    BadChar,
}

impl FormError {
    /// What the card says about it. Each sentence is true of its own error only (a name with a tab
    /// in it is not "too long").
    pub fn note(self) -> &'static str {
        match self {
            FormError::Empty => EMPTY,
            FormError::TooLong => TOO_LONG,
            FormError::BadChar => BAD_CHAR,
        }
    }

    /// Why `clean_name` refuses `name`: too long is said first (it is the one the person can
    /// act on at a glance), then a control character; what is left (nothing, white space, or
    /// nothing visible) is "no name". The rule of what a name is stays `clean_name`'s: this only
    /// tells the person which of its refusals it was.
    pub fn why(name: &str) -> FormError {
        let trimmed = name.trim();
        if trimmed.chars().count() > MAX_NAME_CHARS {
            FormError::TooLong
        } else if trimmed.chars().any(char::is_control) {
            FormError::BadChar
        } else {
            FormError::Empty
        }
    }
}

/// What a card says about the name typed so far, when it says anything: `error` is what
/// `command_for` refused it for (none when it would run), `typed` whether the field has any text,
/// `tried` whether the person already pressed Create on it. An empty field says nothing until
/// then (the placeholder does); text that is only white space (or nothing visible) says "Give it a
/// name." at once, and so does an attempt on nothing (P5 review L4).
pub fn hint(error: Option<FormError>, typed: bool, tried: bool) -> Option<&'static str> {
    match error? {
        FormError::Empty => (typed || tried).then_some(EMPTY),
        other => Some(other.note()),
    }
}

/// The command a card runs for `name`, `icon`, `shared` and `accent` (the field, the chosen icon, the
/// signed-in switch and the chosen colour; what a card does not have is ignored). `accent` is what
/// the colour row asks for (`accent_asked`): New Space always sends it (`space.new` would otherwise
/// pick the next free colour, which is what the row shows to begin with), Rename only when the person
/// changed it, and the Colour card is nothing else. `None` leaves it out.
pub fn command_for(
    card: &Card,
    name: &str,
    icon: &str,
    shared: bool,
    accent: Option<u8>,
) -> Result<Command, FormError> {
    let named = || clean_name(name).ok_or_else(|| FormError::why(name));
    let with_accent = |mut params: Value| {
        if let (Some(accent), Some(map)) = (accent, params.as_object_mut()) {
            map.insert("accent".to_owned(), json!(accent));
        }
        params
    };
    Ok(match card {
        Card::NewSpace => Command::new(
            "space.new",
            with_accent(json!({ "name": named()?, "icon": icon, "sharesSignIns": shared })),
        ),
        Card::RenameSpace(space) => Command::new(
            "space.rename",
            with_accent(json!({ "space": space.get(), "name": named()? })),
        ),
        Card::SpaceColour(space) => Command::new(
            "space.setAccent",
            json!({ "space": space.get(), "accent": accent.unwrap_or(0) }),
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

/// The colour a card asks for with its answer, when it asks: `now` is the swatch chosen, `opened` the
/// colour the card started on (`CardSpec::accent`). New Space and the Colour card ask for what is
/// chosen; Rename only when it is not what the space had (a rename that leaves the colour alone must
/// not overwrite a colour a script gave the space meanwhile); the other cards have no colour.
pub fn accent_asked(card: &Card, now: u8, opened: Option<u8>) -> Option<u8> {
    match card {
        Card::NewSpace | Card::SpaceColour(_) => Some(now),
        Card::RenameSpace(_) => (opened != Some(now)).then_some(now),
        Card::Icons(_)
        | Card::DeleteSpace(_)
        | Card::NewProfile
        | Card::RenameProfile(_)
        | Card::DeleteProfile(_) => None,
    }
}

// ---- the menus ---------------------------------------------------------------------------------------

/// The line that stands where "New Profile…" would be at the limit (in the chip's menu and in the
/// space menu's Profile section: one sentence).
pub fn profiles_full_line() -> String {
    format!("You have {PROFILE_CAP} profiles.")
}

/// The chip's profile menu (the new-tab page's): every profile with a check on the current one,
/// `New Profile…` (a line instead at the limit), and for the current one `Rename Profile…` and
/// `Delete Profile…` (never on Personal).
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
    // The actions are pinned under the list: a long list scrolls above them and they stay in
    // reach (up to 16 profiles in a window as low as 360 points).
    rows.push(Row::rule().pinned());
    // At the limit a card for one more cannot succeed: not offered (P5 review M2), and a line says
    // why (the same one the space menu has: P6 review L4).
    if at_profile_cap(state) {
        rows.push(Row::status(profiles_full_line()).pinned());
    } else {
        rows.push(Row::item("New Profile\u{2026}", Action::Open(Card::NewProfile)).pinned());
    }
    rows.push(
        Row::item(
            "Rename Profile\u{2026}",
            Action::Open(Card::RenameProfile(current.clone())),
        )
        .pinned(),
    );
    if !current.is_personal() {
        rows.push(
            Row::item(
                "Delete Profile\u{2026}",
                Action::Open(Card::DeleteProfile(current.clone())),
            )
            .pinned(),
        );
    }
    rows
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
    /// What else happens, said last and dimmer: a profile card's switch of profile (P5 review L5).
    pub after: Option<String>,
    pub field: Option<FieldSpec>,
    /// The icon the card starts on: the new space's (the first not in use), or the space's own.
    pub icon: Option<String>,
    /// The sign-in switch, and where it starts (New Space only).
    pub shared: Option<bool>,
    /// The colour the card starts on, when it has the row of swatches (New Space, Rename, Colour): the
    /// next free colour for a new space, the space's own otherwise.
    pub accent: Option<u8>,
    /// The confirm button's label (the icon grid has none: picking an icon is the answer).
    pub confirm: Option<&'static str>,
    /// A link under the buttons that opens another card.
    pub link: Option<(&'static str, Card)>,
}

/// What `card` shows for the state as it is on the current OS. `None` when what it is about has
/// gone (a space deleted from a script while the card was being opened) or cannot be asked for
/// (the first space or Personal cannot be deleted).
pub fn spec(card: &Card, state: &BrowserState) -> Option<CardSpec> {
    spec_for(card, state, crate::ui::os_copy::IS_WINDOWS)
}

/// `spec` worded for macOS (`pc == false`) or Windows (`pc == true`, parity `D-20`, `B-01`).
pub fn spec_for(card: &Card, state: &BrowserState, pc: bool) -> Option<CardSpec> {
    let copy = crate::ui::os_copy::for_pc(pc);
    let base = |title: String| CardSpec {
        card: card.clone(),
        title,
        detail: None,
        after: None,
        field: None,
        icon: None,
        shared: None,
        accent: None,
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
            accent: Some(state.spaces.next_accent()),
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
                accent: Some(space.accent),
                confirm: Some("Rename"),
                ..base("Rename Space".to_owned())
            }
        }
        Card::SpaceColour(id) => {
            let space = state.spaces.get(*id)?;
            CardSpec {
                accent: Some(space.accent),
                confirm: Some("Set"),
                ..base("Colour".to_owned())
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
                        copy.delete_space_signed_out
                    }
                    .to_owned(),
                ),
                confirm: Some("Delete"),
                ..base(quoted(&space.name))
            }
        }
        Card::NewProfile => CardSpec {
            detail: Some(NEW_PROFILE_DETAIL.to_owned()),
            after: Some(NEW_PROFILE_SWITCHES.to_owned()),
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
            // The engine enters Personal when the current profile is deleted (the card is only
            // ever opened for the current one); Personal's own name, as it may have been renamed.
            let home = state
                .profiles
                .get(&ProfileId::personal())
                .map_or("Personal", |p| p.name.as_str());
            CardSpec {
                detail: Some(copy.delete_profile.to_owned()),
                after: Some(delete_profile_switches(home)),
                confirm: Some("Delete"),
                ..base(quoted(&profile.name))
            }
        }
    })
}

/// What a card is about, as it was when the card opened: the space or the profile, by id AND
/// name. Ids come back (`SpaceId::next_after` is the highest plus one, a profile's id is reused
/// after a delete), so the id alone could name a different one by the time the person answers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Subject {
    Space(SpaceId, String),
    Profile(ProfileId, String),
}

/// The subject of `card` for the state as it is (none for the cards that make something new, and
/// for a space or profile that is gone).
pub fn subject(card: &Card, state: &BrowserState) -> Option<Subject> {
    match card {
        Card::NewSpace | Card::NewProfile => None,
        Card::RenameSpace(id) | Card::Icons(id) | Card::SpaceColour(id) | Card::DeleteSpace(id) => {
            state
                .spaces
                .get(*id)
                .map(|s| Subject::Space(s.id, s.name.clone()))
        }
        Card::RenameProfile(id) | Card::DeleteProfile(id) => state
            .profiles
            .get(id)
            .map(|p| Subject::Profile(p.id.clone(), p.name.clone())),
    }
}

/// Is `card`, opened about `opened`, still about the same thing in `state`? The answer of a card is
/// run only if so: a stale Delete card must never delete a different space.
pub fn card_is_current(card: &Card, opened: &Option<Subject>, state: &BrowserState) -> bool {
    spec(card, state).is_some() && subject(card, state) == *opened
}

/// Can a menu row's `action` still be run for the state as it is (the space or profile it names is
/// still there)?
pub fn action_is_current(action: &Action, state: &BrowserState) -> bool {
    match action {
        Action::Enter(space) | Action::Move { space, .. } => state.spaces.get(*space).is_some(),
        Action::SwitchProfile(profile) => state.profiles.get(profile).is_some(),
        Action::Open(card) => spec(card, state).is_some(),
    }
}

/// What the bar's item `kind` says instead of opening a card, when the card could not succeed: the
/// 33rd space, the 17th profile (the space menu shows a line instead of `New Space…` and `New
/// Profile…` there, and the chip's profile menu one instead of `New Profile…`).
pub fn cap_notice(kind: CardKind, state: &BrowserState) -> Option<String> {
    match kind {
        CardKind::NewSpace if at_space_cap(state) => Some(spaces_full()),
        CardKind::NewProfile if at_profile_cap(state) => Some(profiles_full()),
        CardKind::NewSpace
        | CardKind::NewProfile
        | CardKind::RenameSpace
        | CardKind::RenameProfile
        | CardKind::DeleteProfile => None,
    }
}

/// The card a menu item of the bar (`CardKind`) opens, for the state as it is: the same cards the
/// foot opens, about the current space or the current profile (the bar's items act on those).
pub fn card_for(kind: CardKind, state: &BrowserState) -> Card {
    match kind {
        CardKind::NewSpace => Card::NewSpace,
        CardKind::RenameSpace => Card::RenameSpace(state.spaces.current()),
        CardKind::NewProfile => Card::NewProfile,
        CardKind::RenameProfile => Card::RenameProfile(state.profiles.current().clone()),
        CardKind::DeleteProfile => Card::DeleteProfile(state.profiles.current().clone()),
    }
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

/// The swatches of the colour row (P6): 22 points across, 3 between them, so that eight make one row
/// of 197 points in a full card (198 inside its padding). A narrower card (a narrow sidebar) takes
/// two rows of four.
const SWATCH: f32 = 22.;
const SWATCH_GAP: f32 = 3.;

/// The width of `columns` swatches side by side.
fn swatch_row_w(columns: usize) -> f32 {
    f(columns) * SWATCH + f(columns.saturating_sub(1)) * SWATCH_GAP
}

/// How many swatches go in one row of a card `card_w` points wide: all eight where they fit, else
/// four (two rows), else two.
pub fn swatch_columns(card_w: f32) -> usize {
    let room = card_w - 2. * pad_for(card_w) - 2.;
    [8, 4, 2]
        .into_iter()
        .find(|columns| swatch_row_w(*columns) <= room)
        .unwrap_or(2)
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
    /// The swatch chosen in the colour row (0 to 7). It is the card's own until the answer: nothing
    /// is tinted by a swatch that is only chosen, and Cancel leaves the space as it was.
    accent: u8,
    /// The icon grid is showing in place of the form (New Space's icon button).
    choosing: bool,
    /// Create was pressed on a name it would not take (an empty field says "Give it a name." only
    /// from then on, `hint`).
    tried: bool,
    /// The control that has the keyboard (`controls` is the Tab order); `None` on a question until
    /// a Tab moves it, so that Return is the default button.
    at: Option<Control>,
    focus: FocusHandle,
    shown_at: Instant,
    /// The button a press began on, until its release (`PressOrigin`).
    pressed: PressOrigin,
    /// The card's scroll state: a card taller than its room scrolls, and Tab brings the control that
    /// has the keyboard into view (`body_child`).
    scroll: ScrollHandle,
    _input: Option<Subscription>,
    /// The field changing redraws the card: Create is disabled while the name is refused.
    _typing: Option<Subscription>,
}

impl EventEmitter<CardEvent> for CardView {}

impl CardView {
    /// The card for `spec`, `width` points wide (the sidebar may be narrower than `CARD_W`), with
    /// the keyboard: in its name field, or on the card itself when it has no field (a question
    /// answers to Return and Esc, and to Tab).
    pub fn new(
        spec: CardSpec,
        width: f32,
        window: &mut Window,
        cx: &mut Context<CardView>,
    ) -> CardView {
        let inner = (width - 2. * pad_for(width) - 2.).max(80.);
        let (input, sub, typing) = match &spec.field {
            Some(field) => {
                let (text, placeholder) = (field.initial.clone(), field.placeholder);
                let input =
                    cx.new(|cx| TextInput::new(text, false, placeholder, cx).width(px(inner)));
                let sub = cx.subscribe_in(&input, window, |this, _, e: &InputEvent, window, cx| {
                    trampoline::guard(|| this.on_input(*e, window, cx));
                });
                let typing = cx.observe(&input, |_, _, cx| {
                    trampoline::guard(|| cx.notify());
                });
                (Some(input), Some(sub), Some(typing))
            }
            None => (None, None, None),
        };
        let mut card = CardView {
            icon: spec.icon.clone().unwrap_or_default(),
            shared: spec.shared.unwrap_or(true),
            accent: spec.accent.unwrap_or(0).min(LAST_ACCENT),
            choosing: matches!(spec.card, Card::Icons(_)),
            at: first_focus(&spec.card),
            spec,
            width,
            input,
            tried: false,
            focus: cx.focus_handle(),
            shown_at: Instant::now(),
            pressed: PressOrigin::default(),
            scroll: ScrollHandle::new(),
            _input: sub,
            _typing: typing,
        };
        card.take_keyboard(window, cx);
        card
    }

    /// The keyboard goes to the name field, or to the card when it has none (or when the icon grid
    /// is showing).
    fn take_keyboard(&mut self, window: &mut Window, cx: &mut Context<CardView>) {
        match &self.input {
            Some(input) if !self.choosing => {
                let focus = input.read(cx).focus_handle().clone();
                window.focus(&focus, cx);
                self.at = Some(Control::Name);
            }
            _ => window.focus(&self.focus, cx),
        }
    }

    /// Is `handle` this card's own: the card itself or its name field? (The foot asks, to tell a
    /// keyboard that is still the card's from one that something else has taken.)
    pub fn owns(&self, handle: &FocusHandle, cx: &gpui::App) -> bool {
        *handle == self.focus
            || self
                .input
                .as_ref()
                .is_some_and(|input| input.read(cx).focus_handle() == handle)
    }

    /// The engine refused what the card asked (the notice bar says why): the card stays as it is,
    /// with what was typed, and the keyboard is where the person had it.
    pub fn refused(&mut self, window: &mut Window, cx: &mut Context<CardView>) {
        self.take_keyboard(window, cx);
        cx.notify();
    }

    /// What is typed in the name field now (nothing for a card that has none).
    fn typed(&self, cx: &gpui::App) -> String {
        self.input
            .as_ref()
            .map(|i| i.read(cx).text().to_owned())
            .unwrap_or_default()
    }

    /// What the card would run now, or why it would not.
    fn verdict(&self, cx: &gpui::App) -> Result<Command, FormError> {
        command_for(
            &self.spec.card,
            &self.typed(cx),
            &self.icon,
            self.shared,
            accent_asked(&self.spec.card, self.accent, self.spec.accent),
        )
    }

    /// Can the confirm button be pressed? Not while the name would be refused.
    fn confirm_enabled(&self, cx: &gpui::App) -> bool {
        !has_field(&self.spec.card) || self.verdict(cx).is_ok()
    }

    fn on_input(&mut self, e: InputEvent, window: &mut Window, cx: &mut Context<CardView>) {
        match e {
            InputEvent::Submit => self.confirm(window, cx),
            InputEvent::Cancel => cx.emit(CardEvent::Close),
            InputEvent::Next => self.move_focus(false, window, cx),
        }
    }

    /// Tab (`back`: Shift-Tab): the keyboard goes to the next control (`tab_to`). A control that is
    /// not the name field takes GPUI focus on the card itself, which reads the keys; the field takes
    /// it back with the text input's own.
    fn move_focus(&mut self, back: bool, window: &mut Window, cx: &mut Context<CardView>) {
        let order = controls(&self.spec.card, self.confirm_enabled(cx));
        let Some(to) = tab_to(&order, self.at, back) else {
            return;
        };
        self.at = Some(to);
        match (&self.input, to) {
            (Some(input), Control::Name) => {
                let focus = input.read(cx).focus_handle().clone();
                window.focus(&focus, cx);
            }
            _ => window.focus(&self.focus, cx),
        }
        // A card taller than its room scrolls: the control that has the keyboard comes into view.
        let spec = &self.spec;
        if let Some(child) = scroll_child(
            &spec.card,
            spec.field.is_some(),
            spec.accent.is_some(),
            spec.shared.is_some(),
            spec.link.is_some(),
            to,
        ) {
            self.scroll.scroll_to_item(child);
        }
        cx.notify();
    }

    /// The answer: the command, or the field takes the keyboard again (an empty name is not one).
    fn confirm(&mut self, window: &mut Window, cx: &mut Context<CardView>) {
        match self.verdict(cx) {
            Ok(command) => cx.emit(CardEvent::Run(command)),
            Err(_) => {
                self.tried = true;
                self.take_keyboard(window, cx);
                cx.notify();
            }
        }
    }

    /// A press of `button`, by the pointer or the keyboard. A destructive confirm ignores one that
    /// lands as the card appears (`confirm_counts`), and a confirm that cannot be pressed (a name
    /// that would be refused) does nothing.
    fn press(&mut self, button: Button, window: &mut Window, cx: &mut Context<CardView>) {
        match button {
            Button::Cancel => cx.emit(CardEvent::Close),
            Button::Confirm => {
                if self.confirm_enabled(cx)
                    && confirm_counts(&self.spec.card, button, self.shown_at, Instant::now())
                {
                    self.confirm(window, cx);
                }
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

    /// A swatch was chosen: the colour row takes it (nothing outside the card changes). The Colour card
    /// is answered by a click on one, as the Icon card is; on a form it only chooses.
    fn chose_colour(&mut self, accent: u8, window: &mut Window, cx: &mut Context<CardView>) {
        self.accent = accent.min(LAST_ACCENT);
        self.at = Some(Control::Colour);
        if matches!(self.spec.card, Card::SpaceColour(_)) {
            self.confirm(window, cx);
        } else {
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

    /// The keys the card reads when the keyboard is on it and not in its name field (and Shift-Tab
    /// from the field): `key_act` says what each does, this does it.
    fn key_down(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<CardView>) {
        let mods = e.keystroke.modifiers;
        // Shift alone goes with Tab; any other modifier makes it a shortcut that is not ours.
        if mods.control || mods.alt || mods.platform || mods.function {
            return;
        }
        let key = e.keystroke.key.as_str();
        let act = if self.choosing {
            // The grid reads Esc only (a pick is a click).
            if key == "escape" {
                Act::Escape
            } else {
                Act::Pass
            }
        } else {
            key_act(
                &self.spec.card,
                self.at,
                key,
                mods.shift,
                self.confirm_enabled(cx),
            )
        };
        match act {
            Act::Pass => return,
            Act::Escape => self.escape(window, cx),
            Act::Tab { back } => self.move_focus(back, window, cx),
            Act::Press(button) => self.press(button, window, cx),
            Act::OpenIcons => {
                self.choosing = true;
                window.focus(&self.focus, cx);
                cx.notify();
            }
            Act::Toggle => {
                self.shared = !self.shared;
                cx.notify();
            }
            Act::Choose { shared } => {
                self.shared = shared;
                cx.notify();
            }
            Act::Colour(step) => {
                self.accent = stepped_accent(self.accent, step);
                cx.notify();
            }
        }
        cx.stop_propagation();
    }

    /// `child` with the keyboard's ring around it when `on`: two points of the accent a point off
    /// the control, so it shows on a filled button too. It takes no room (negative margin), so the
    /// card does not move when the keyboard does.
    pub(super) fn ringed(
        on: bool,
        theme: Theme,
        radius: f32,
        child: gpui::AnyElement,
    ) -> gpui::AnyElement {
        let ring: gpui::Hsla = if on {
            theme.accent.into()
        } else {
            gpui::transparent_black()
        };
        div()
            .flex()
            .flex_none()
            .p(px(RING_GAP))
            .m(px(-(RING_GAP + RING_W)))
            .rounded(px(radius + RING_GAP + RING_W))
            .border_2()
            .border_color(ring)
            .child(child)
            .into_any_element()
    }

    /// A button of the card, acting on the mouse going up (or on Return and Space when the keyboard
    /// is on it). A button that cannot be pressed is dimmed.
    fn pill(&self, pill: Pill, theme: Theme, cx: &mut Context<CardView>) -> gpui::AnyElement {
        let Pill {
            id,
            label,
            button,
            tone,
            enabled,
        } = pill;
        let (ink, edge, fill) = tone.colours(theme);
        let hover = tone.hover(theme);
        let focused = self.at
            == Some(match button {
                Button::Cancel => Control::Cancel,
                Button::Confirm => Control::Confirm,
            });
        let pill = div()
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
            .when(enabled, |d| d.hover(|s| s.bg(hover)))
            .when(!enabled, |d| d.opacity(DISABLED))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(guarded(
                    move |this: &mut CardView,
                          _: &MouseDownEvent,
                          _: &mut Window,
                          _: &mut Context<CardView>| {
                        this.pressed.down_on(button);
                    },
                )),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(guarded(
                    move |this: &mut CardView,
                          _: &MouseUpEvent,
                          window: &mut Window,
                          cx: &mut Context<CardView>| {
                        // Only a click that began on this button is an answer.
                        if this.pressed.up_on(button) {
                            this.press(button, window, cx);
                        }
                    },
                )),
            )
            // A release off the button forgets the press (the pointer left it: an aborted click).
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(guarded(
                    move |this: &mut CardView,
                          _: &MouseUpEvent,
                          _: &mut Window,
                          _: &mut Context<CardView>| {
                        this.pressed.up_outside(button);
                    },
                )),
            )
            .child(label)
            .into_any_element();
        CardView::ringed(focused, theme, 6., pill)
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
                                this.at = Some(Control::Switch);
                                cx.notify();
                            },
                        )),
                    )
                    .child(label)
            };
        // Its ring is its own two points of edge (it is as wide as the card, so there is no room
        // outside it for a wrapper): the accent when the keyboard is on it, nothing otherwise.
        let ring: gpui::Hsla = if self.at == Some(Control::Switch) {
            theme.accent.into()
        } else {
            gpui::transparent_black()
        };
        div()
            .flex()
            .w_full()
            .border_2()
            .border_color(ring)
            .gap(px(2.))
            .rounded(px(8.))
            .bg(theme.chrome)
            .child(option("signed-in", SIGNED_IN, true, cx))
            .child(option("signed-out", SIGNED_OUT, false, cx))
            .into_any_element()
    }

    /// The 6 by 4 grid of icons, the chosen one on a wash.
    fn grid(&self, theme: Theme, cx: &mut Context<CardView>) -> gpui::AnyElement {
        let pills = tints(Look::Side, theme);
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
                .when(chosen, |d| d.bg(pills.selected))
                .when(!chosen, |d| d.hover(|s| s.bg(pills.hover)))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(guarded(
                        move |this: &mut CardView,
                              e: &MouseDownEvent,
                              window: &mut Window,
                              cx: &mut Context<CardView>| {
                            // Not the second press of a double click on the row that opened the
                            // grid under the pointer.
                            if cell_press_counts(e.click_count) {
                                this.chose_icon(icon, window, cx);
                            }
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

impl CardView {
    /// The row of eight swatches and the name of the chosen colour under it. The chosen swatch has the
    /// keyboard's ring (the accent, two points); the row has one of its own while the keyboard is on
    /// it. A click chooses (`chose_colour`); the second press of a double click does not, as on the
    /// icon grid.
    fn colour_row(&self, theme: Theme, cx: &mut Context<CardView>) -> gpui::AnyElement {
        let cells = (0..=LAST_ACCENT).map(|n| {
            let dot = div()
                .id(("swatch", usize::from(n)))
                .size(px(SWATCH))
                .flex_none()
                .rounded_full()
                .bg(accent_swatch(n))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(guarded(
                        move |this: &mut CardView,
                              e: &MouseDownEvent,
                              window: &mut Window,
                              cx: &mut Context<CardView>| {
                            if cell_press_counts(e.click_count) {
                                this.chose_colour(n, window, cx);
                            }
                        },
                    )),
                )
                .into_any_element();
            CardView::ringed(n == self.accent, theme, SWATCH / 2., dot)
        });
        let columns = swatch_columns(self.width);
        let row = div()
            .flex()
            .flex_wrap()
            .w(px(swatch_row_w(columns)))
            .gap_x(px(SWATCH_GAP))
            .gap_y(px(SWATCH_GAP + RING_W * 2.))
            .children(cells.collect::<Vec<_>>())
            .into_any_element();
        let row = CardView::ringed(self.at == Some(Control::Colour), theme, 14., row);
        let name = SPACE_ACCENT_NAMES
            .get(usize::from(self.accent))
            .copied()
            .unwrap_or_default();
        div()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(6.))
            .w_full()
            .child(row)
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(theme.ink_dim)
                    .child(name),
            )
            .into_any_element()
    }
}

/// One button of the card: its element id, its words, what it is, how it looks, and whether it can
/// be pressed.
#[derive(Clone, Copy)]
struct Pill {
    id: &'static str,
    label: &'static str,
    button: Button,
    tone: Tone,
    enabled: bool,
}

/// The keyboard's ring: its width (`border_2`), and the gap between it and the control.
const RING_W: f32 = 2.;
const RING_GAP: f32 = 1.;
/// How faint a button that cannot be pressed is drawn.
const DISABLED: f32 = 0.4;

/// The padding around a card's content: a narrow sidebar gets a card with less of it.
fn pad_for(width: f32) -> f32 {
    if width >= 208. { 16. } else { 12. }
}

/// `colour` with its red, green and blue scaled by `by` (a shade darker for `by` below one).
fn darker(colour: Rgba, by: f32) -> Rgba {
    Rgba {
        r: colour.r * by,
        g: colour.g * by,
        b: colour.b * by,
        a: colour.a,
    }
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
    /// What the button's fill is under the pointer. A filled button keeps its fill and goes a
    /// shade darker (its ink is white: the sidebar's light grey hover would leave white on near
    /// white); the others take the sidebar's hover grey.
    fn hover(self, theme: Theme) -> Rgba {
        match self {
            Tone::Filled => darker(theme.accent, 0.86),
            Tone::Plain | Tone::Default | Tone::Danger => theme.tab_hover,
        }
    }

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
            // Every press on the card is heard here FIRST (the capture phase runs before a button's
            // own handler): a press that is not on a button forgets an aborted one (P6 review L10),
            // and a button's own handler then sets its origin.
            .capture_any_mouse_down(cx.listener(guarded(
                |this: &mut CardView,
                 _: &MouseDownEvent,
                 _: &mut Window,
                 _: &mut Context<CardView>| {
                    this.pressed.down_elsewhere();
                },
            )))
            // A press on any part of the card that is not its field (the title, the switch, the
            // padding) must leave the keyboard where it was: GPUI would give it to the card's
            // root, and then to the popover around it, and the name field would stop taking
            // text. This runs before those two (a bubble-phase listener runs in the reverse order
            // of registration, and an element's own come after its focus handling).
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(guarded(
                    |this: &mut CardView,
                     _: &MouseDownEvent,
                     window: &mut Window,
                     cx: &mut Context<CardView>| {
                        window.prevent_default();
                        this.take_keyboard(window, cx);
                    },
                )),
            )
            .flex()
            .flex_col()
            .items_center()
            .w_full()
            .min_h(px(0.))
            .overflow_y_scroll()
            .track_scroll(&self.scroll);
        // The Icon card, and the grid of New Space's icon button: the icons alone.
        if self.choosing {
            return root.p(px(GRID_PAD)).child(self.grid(theme, cx));
        }
        let destructive = self.spec.card.destructive();
        let mut body = root.gap(px(12.)).p(px(pad));
        if self.spec.card == Card::NewSpace {
            // The space's icon, a button for the grid of the others (they are not all laid out).
            let icon_button = div()
                .id("pick-icon")
                .flex()
                .items_center()
                .justify_center()
                .w(px(44.))
                .h(px(40.))
                .rounded(px(10.))
                .text_size(px(20.))
                .hover(|s| s.bg(tints(Look::Side, theme).hover))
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
                .child(self.icon.clone())
                .into_any_element();
            body = body.child(CardView::ringed(
                self.at == Some(Control::Icon),
                theme,
                10.,
                icon_button,
            ));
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
        if let Some(after) = &self.spec.after {
            words = words.child(
                div()
                    .text_size(px(11.))
                    .text_color(theme.ink_dim)
                    .child(after.clone()),
            );
        }
        body = body.child(words);
        let enabled = self.confirm_enabled(cx);
        if let Some(input) = &self.input {
            // The field and its note are ONE child of the body, so that the note being there or not
            // does not move the children after it (`body_child` counts them).
            let mut fields = div()
                .flex()
                .flex_col()
                .items_center()
                .gap(px(12.))
                .w_full()
                .child(input.clone());
            let typed = self.typed(cx);
            let note = hint(self.verdict(cx).err(), !typed.is_empty(), self.tried);
            if let Some(note) = note {
                fields = fields.child(div().text_size(px(11.)).text_color(theme.warn).child(note));
            }
            body = body.child(fields);
        }
        if self.spec.accent.is_some() {
            body = body.child(self.colour_row(theme, cx));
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
                Pill {
                    id: "card-cancel",
                    label: "Cancel",
                    button: Button::Cancel,
                    tone: cancel_tone,
                    enabled: true,
                },
                theme,
                cx,
            ));
        if let Some(label) = self.spec.confirm {
            buttons = buttons.child(self.pill(
                Pill {
                    id: "card-confirm",
                    label,
                    button: Button::Confirm,
                    tone: confirm_tone,
                    enabled,
                },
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
                    .hover(|s| s.bg(tints(Look::Side, theme).hover).text_color(theme.ink))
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

    /// `command_for` with no colour asked: what the tests of P5 mean (the colour row has tests of its
    /// own, which call `super::command_for` with one).
    fn command_for(
        card: &Card,
        name: &str,
        icon: &str,
        shared: bool,
    ) -> Result<Command, FormError> {
        super::command_for(card, name, icon, shared, None)
    }

    fn space(id: u64, name: &str, icon: &str, shares: bool) -> Space {
        Space {
            id: SpaceId::from_raw(id),
            name: name.to_owned(),
            icon: icon.to_owned(),
            shares_sign_ins: shares,
            agent: false,
            accent: 0,
            new_tab: None,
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
        let signed_out_mac =
            spec_for(&Card::DeleteSpace(SpaceId::from_raw(3)), &st, false).unwrap();
        assert_eq!(signed_out_mac.title, "Delete \u{201c}Banking\u{201d}?");
        assert_eq!(
            signed_out_mac.detail.as_deref(),
            Some(
                "Its tabs close, and its cookies and sign-ins are erased from this Mac. History and bookmarks stay."
            )
        );
        let signed_out_win = spec_for(&Card::DeleteSpace(SpaceId::from_raw(3)), &st, true).unwrap();
        assert_eq!(
            signed_out_win.detail.as_deref(),
            Some(
                "Its tabs close, and its cookies and sign-ins are erased from this PC. History and bookmarks stay."
            )
        );
        assert_eq!(
            spec(&Card::DeleteSpace(SpaceId::from_raw(3)), &st),
            spec_for(
                &Card::DeleteSpace(SpaceId::from_raw(3)),
                &st,
                crate::ui::os_copy::IS_WINDOWS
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
        assert_eq!(signed_out_mac.confirm, Some("Delete"));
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
        let delete_mac = spec_for(&Card::DeleteProfile(p2.clone()), &st, false).unwrap();
        assert_eq!(delete_mac.title, "Delete \u{201c}Work\u{201d}?");
        assert_eq!(
            delete_mac.detail.as_deref(),
            Some(
                "Its spaces go with their tabs and pins, and its cookies, sign-ins, history and bookmarks are erased from this Mac."
            )
        );
        let delete_win = spec_for(&Card::DeleteProfile(p2.clone()), &st, true).unwrap();
        assert_eq!(
            delete_win.detail.as_deref(),
            Some(
                "Its spaces go with their tabs and pins, and its cookies, sign-ins, history and bookmarks are erased from this PC."
            )
        );
        assert_eq!(
            spec(&Card::DeleteProfile(p2.clone()), &st),
            spec_for(
                &Card::DeleteProfile(p2.clone()),
                &st,
                crate::ui::os_copy::IS_WINDOWS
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
                Err(FormError::TooLong)
            );
            assert_eq!(
                command_for(&card, "a\u{7}b", "🏠", true),
                Err(FormError::BadChar)
            );
            assert_eq!(
                command_for(&card, "a\tb", "🏠", true),
                Err(FormError::BadChar)
            );
            assert!(command_for(&card, &"x".repeat(40), "🏠", true).is_ok());
            // The count is of characters, not bytes: forty emoji fit, forty-one do not.
            assert!(command_for(&card, &"😀".repeat(40), "🏠", true).is_ok());
            assert_eq!(
                command_for(&card, &"😀".repeat(41), "🏠", true),
                Err(FormError::TooLong)
            );
        }
        assert_eq!(FormError::Empty.note(), "Give it a name.");
        // A question needs no name.
        assert!(command_for(&Card::DeleteSpace(SpaceId::from_raw(2)), "", "", true).is_ok());
    }

    /// L7: each refusal says its own true sentence. A name with a tab in it is not "too long".
    #[test]
    fn the_hint_says_what_is_true_of_the_name() {
        assert_eq!(FormError::TooLong.note(), "Up to 40 characters.");
        let bad = FormError::BadChar.note();
        assert!(!bad.contains("40"), "{bad}");
        assert!(bad.contains("control"), "{bad}");
        // What `clean_name` refuses is told apart by `why`.
        assert_eq!(FormError::why(&"x".repeat(41)), FormError::TooLong);
        assert_eq!(FormError::why("a\tb"), FormError::BadChar);
        assert_eq!(FormError::why("   "), FormError::Empty);
        assert_eq!(FormError::why(""), FormError::Empty);
        // And the card shows "Up to 40 characters." only for the first: the note a pasted tab gets
        // is the other one.
        let pasted = command_for(&Card::NewSpace, "Work\tspace", "🏠", true).unwrap_err();
        assert_ne!(pasted.note(), "Up to 40 characters.");
    }

    /// P5 review L4: a name of white space only says "Give it a name." at once, an empty field only
    /// after an attempt, and a name that would run says nothing. The other two refusals are told
    /// as soon as they are true.
    #[test]
    fn a_name_that_is_no_name_is_told_and_create_is_disabled() {
        let run = |text: &str| command_for(&Card::NewSpace, text, "🏠", true).err();
        // Three spaces: refused as nothing, so Create is off and the hint is up at once.
        assert_eq!(run("   "), Some(FormError::Empty));
        assert_eq!(hint(run("   "), true, false), Some("Give it a name."));
        // A tab or a no-break space: white space too.
        assert_eq!(hint(run("\t \u{a0}"), true, false), Some("Give it a name."));
        // Nothing typed yet: the placeholder is enough, until Create is tried on it.
        assert_eq!(hint(run(""), false, false), None);
        assert_eq!(hint(run(""), false, true), Some("Give it a name."));
        // A name that runs: no hint, whatever was tried.
        assert_eq!(hint(run("Work"), true, true), None);
        // The other two are told when they are true, tried or not.
        assert_eq!(
            hint(run(&"x".repeat(41)), true, false),
            Some("Up to 40 characters.")
        );
        assert_eq!(
            hint(run("a\u{7}b"), true, false),
            Some("No tabs or other control characters.")
        );
    }

    /// M4: the params come from `serde_json`, never from formatting text: names with quotes,
    /// backslashes and emoji arrive as the same text, and the params text parses back to them.
    #[test]
    fn names_with_quotes_backslashes_and_emoji_survive_into_the_params() {
        let p2 = ProfileId::parse("p2").unwrap();
        let names = [
            r#"He said "hi""#,
            r"C:\Users\me",
            r"back\slash\",
            r#"\""#,
            "\u{1f600} Ünï",
            "👩\u{200d}💻 Dev",
            r#"{"name":"x"}"#,
            "'; DROP",
        ];
        for name in names {
            for card in [
                Card::NewSpace,
                Card::RenameSpace(SpaceId::from_raw(2)),
                Card::NewProfile,
                Card::RenameProfile(p2.clone()),
            ] {
                let command = command_for(&card, name, "📚", false)
                    .unwrap_or_else(|e| panic!("{card:?} {name:?}: {e:?}"));
                // The name is the value, exactly...
                assert_eq!(command.params["name"], json!(name), "{card:?} {name:?}");
                // ...and the params as text parse back to the same value.
                let text = command.params.to_string();
                let back: Value = serde_json::from_str(&text).unwrap();
                assert_eq!(back, command.params, "{text}");
            }
        }
        // A newline is a control character: the card refuses it (a paste turns one into a space).
        for card in [Card::NewSpace, Card::NewProfile] {
            assert_eq!(
                command_for(&card, "two\nlines", "🏠", true),
                Err(FormError::BadChar)
            );
            assert_eq!(
                command_for(&card, "two\r\nlines", "🏠", true),
                Err(FormError::BadChar)
            );
        }
    }

    /// M4 (source): no param is built by formatting text. The production half of this file does
    /// not put JSON together with `format!`.
    #[test]
    fn the_source_builds_no_params_by_formatting_text() {
        let source = include_str!("space_forms.rs");
        let production = &source[..source.find("#[cfg(test)]").unwrap()];
        for (n, line) in production.lines().enumerate() {
            let line = line.trim_start();
            if line.starts_with("//") {
                continue;
            }
            assert!(
                !(line.contains("format!") && (line.contains("{{") || line.contains("\\\""))),
                "line {}: {line}",
                n + 1
            );
        }
        assert!(production.contains("json!({ \"name\": named()?"));
    }

    fn every_card() -> Vec<Card> {
        let p2 = ProfileId::parse("p2").unwrap();
        vec![
            Card::NewSpace,
            Card::RenameSpace(SpaceId::from_raw(2)),
            Card::Icons(SpaceId::from_raw(2)),
            Card::SpaceColour(SpaceId::from_raw(2)),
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
        assert_eq!(destructive.matches("Card::").count(), 8, "{destructive}");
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

    // ---- M4: the decisions that lived in closures are pure functions now --------------------

    /// "Return presses Cancel": a question (no field) answers Return with its default button, and
    /// for a delete that is Cancel; a card with a field leaves Return to the field.
    #[test]
    fn return_on_a_question_presses_cancel_and_a_field_keeps_its_return() {
        for card in every_card() {
            let has_field = spec(
                &card,
                &state(1, &[("personal", "Personal"), ("p2", "Work")]),
            )
            .unwrap()
            .field
            .is_some();
            let answer = return_answer(&card, has_field);
            match &card {
                Card::DeleteSpace(_) | Card::DeleteProfile(_) => {
                    assert!(!has_field, "{card:?} must have no field");
                    assert_eq!(answer, Some(Button::Cancel), "{card:?}");
                }
                Card::NewSpace | Card::NewProfile => {
                    assert!(has_field);
                    assert_eq!(answer, None, "the field submits: {card:?}");
                }
                Card::RenameSpace(_) | Card::RenameProfile(_) => assert_eq!(answer, None),
                // The grid answers by a click, never by Return.
                Card::Icons(_) => assert_eq!(answer, None),
                // The colour card has no field and is no question: Return sets the colour it shows.
                Card::SpaceColour(_) => {
                    assert!(!has_field);
                    assert_eq!(answer, Some(Button::Confirm), "{card:?}");
                }
            }
        }
        // Whatever a card has, Return never confirms a delete.
        for card in [
            Card::DeleteSpace(SpaceId::from_raw(2)),
            Card::DeleteProfile(ProfileId::parse("p2").unwrap()),
        ] {
            assert_ne!(return_answer(&card, false), Some(Button::Confirm));
        }
    }

    /// The 500 ms guard: a destructive confirm ignores a click until `CLICK_GUARD` has passed; no
    /// other button is ever ignored.
    #[test]
    fn a_destructive_confirm_ignores_clicks_for_the_guard_and_nothing_else_does() {
        use crate::ui::dialog_banner::CLICK_GUARD;
        let t0 = Instant::now();
        let delete = Card::DeleteSpace(SpaceId::from_raw(2));
        let just_before = t0 + CLICK_GUARD - std::time::Duration::from_millis(1);
        assert!(!confirm_counts(&delete, Button::Confirm, t0, t0));
        assert!(!confirm_counts(&delete, Button::Confirm, t0, just_before));
        assert!(confirm_counts(
            &delete,
            Button::Confirm,
            t0,
            t0 + CLICK_GUARD
        ));
        // Cancel counts at once, on a delete and on anything.
        assert!(confirm_counts(&delete, Button::Cancel, t0, t0));
        // Create and Rename count at once.
        for card in [
            Card::NewSpace,
            Card::NewProfile,
            Card::RenameSpace(SpaceId::FIRST),
        ] {
            assert!(confirm_counts(&card, Button::Confirm, t0, t0), "{card:?}");
        }
        // A clock that went backwards is no time passed.
        assert!(!confirm_counts(
            &delete,
            Button::Confirm,
            t0 + CLICK_GUARD,
            t0
        ));
    }

    /// L1: a release counts only for the button the press began on.
    /// P6 review L8: a card taller than the window (New Space is about 390 pt, the 360 pt window
    /// allows 270) scrolls, and Tab scrolls the control that has the keyboard into view, so Create is
    /// never below the fold with the ring on it. Each control is drawn in one child of the card's
    /// body, which is what the scroll area knows it by: the pure `body_child` says which, for the
    /// children each card has (the icon button first, then the words, the name field with its note,
    /// the colour row, the switch, the buttons, the link).
    #[test]
    fn each_control_has_the_body_child_it_is_drawn_in() {
        use Control::{Cancel, Colour, Confirm, Icon, Name, Switch};
        let at = |card: &Card, field: bool, colour: bool, switch: bool, c: Control| {
            body_child(card, field, colour, switch, c)
        };
        let new = Card::NewSpace;
        // icon button 0, words 1, name field 2, colour row 3, switch 4, buttons 5.
        assert_eq!(
            [Icon, Name, Colour, Switch, Cancel, Confirm].map(|c| at(&new, true, true, true, c)),
            [Some(0), Some(2), Some(3), Some(4), Some(5), Some(5)]
        );
        // Rename: words 0, field 1, colour row 2, buttons 3 (no switch, no icon button).
        let rename = Card::RenameSpace(SpaceId::from_raw(2));
        assert_eq!(
            [Name, Colour, Cancel, Confirm].map(|c| at(&rename, true, true, false, c)),
            [Some(1), Some(2), Some(3), Some(3)]
        );
        // A profile: words 0, field 1, buttons 2.
        assert_eq!(
            [Name, Cancel, Confirm].map(|c| at(&Card::NewProfile, true, false, false, c)),
            [Some(1), Some(2), Some(2)]
        );
        // The Colour card: words 0, the row 1, buttons 2.
        let colour = Card::SpaceColour(SpaceId::from_raw(2));
        assert_eq!(
            [Colour, Cancel, Confirm].map(|c| at(&colour, false, true, false, c)),
            [Some(1), Some(2), Some(2)]
        );
        // A question: words 0, buttons 1; it has no other control.
        let delete = Card::DeleteSpace(SpaceId::from_raw(2));
        assert_eq!(
            [Cancel, Confirm, Name, Colour].map(|c| at(&delete, false, false, false, c)),
            [Some(1), Some(1), None, None]
        );
        // The Tab order of every card walks the body top to bottom, apart from New Space's icon
        // button, which is drawn first and is the second stop.
        for (card, field, colour_row, switch) in [
            (&rename, true, true, false),
            (&Card::NewProfile, true, false, false),
            (&colour, false, true, false),
        ] {
            let order = controls(card, true);
            let places: Vec<usize> = order
                .iter()
                .filter_map(|c| at(card, field, colour_row, switch, *c))
                .collect();
            assert_eq!(
                places.len(),
                order.len(),
                "{card:?}: every control is drawn"
            );
            assert!(
                places.windows(2).all(|w| w[0] <= w[1]),
                "{card:?}: {places:?}"
            );
        }
    }

    /// P6 review L8, found in the real app: scrolling to the buttons' own child leaves their keyboard
    /// ring (2 pt outside the button) clipped by the card's bottom edge, and the footer link under them
    /// out of sight. On the buttons the card scrolls to the link too, when it has one.
    #[test]
    fn the_buttons_scroll_the_link_under_them_into_view_too() {
        use Control::{Cancel, Confirm, Name};
        let new = Card::NewSpace;
        // New Space with a link: buttons 5, link 6.
        assert_eq!(scroll_child(&new, true, true, true, true, Confirm), Some(6));
        assert_eq!(scroll_child(&new, true, true, true, true, Cancel), Some(6));
        // Without one the buttons' own child; any other control is its own child.
        assert_eq!(
            scroll_child(&new, true, true, true, false, Confirm),
            Some(5)
        );
        assert_eq!(scroll_child(&new, true, true, true, true, Name), Some(2));
        // A control the card does not have: nothing to scroll to.
        let delete = Card::DeleteSpace(SpaceId::from_raw(2));
        assert_eq!(
            scroll_child(&delete, false, false, false, false, Name),
            None
        );
    }

    /// P6 review L8, the wiring: the card's root keeps a scroll handle and `move_focus` scrolls to the
    /// body child of the control the keyboard went to; the body's children come in the order
    /// `body_child` counts them (the name field and its note are ONE child, so the note being there or
    /// not cannot move the others).
    #[test]
    fn tab_scrolls_the_focused_control_into_view() {
        let source = include_str!("space_forms.rs");
        let production = &source[..source.find("#[cfg(test)]").unwrap()];
        let squash = |from: &str, to: &str| -> String {
            let at = production.find(from).unwrap_or_else(|| panic!("{from}"));
            let rest = &production[at..];
            rest[..rest.find(to).unwrap_or(rest.len())]
                .split_whitespace()
                .collect()
        };
        let focus = squash("    fn move_focus(", "    /// The answer: the command");
        let body = focus
            .find("scroll_child(")
            .expect("move_focus must look for the control's child");
        assert!(
            focus[body..].contains("self.scroll.scroll_to_item("),
            "{focus}"
        );
        let render = squash("impl Render for CardView", "#[cfg(test)]");
        assert!(render.contains(".track_scroll(&self.scroll)"), "{render}");
        assert!(render.contains(".overflow_y_scroll()"), "{render}");
        // The order of the body's children is the order `body_child` counts.
        let order: Vec<usize> = [
            "leticon_button=",
            "body=body.child(words);",
            "body=body.child(fields);",
            "self.colour_row(theme,cx)",
            ".child(self.switch(theme,cx))",
            "body=body.child(buttons);",
            ".id(\"card-link\")",
        ]
        .iter()
        .map(|m| {
            render
                .find(m)
                .unwrap_or_else(|| panic!("`{m}` is not in render"))
        })
        .collect();
        assert!(order.windows(2).all(|w| w[0] < w[1]), "{order:?}");
        // The field's child holds the note as well.
        assert!(render.contains("letmutfields="), "{render}");
    }

    /// P6 review L10 (a hole since P5): a press that was aborted (dragged off the button and released
    /// elsewhere, or off the card) must not linger and let a LATER press that began elsewhere (the
    /// title, the padding) and ends over Delete count as a click on it. The press origin is reset by
    /// any press that is not on a button (`down_elsewhere`, at the card's root) and by a release off
    /// the button (`up_outside`); only a release over the button the press began on counts.
    #[test]
    fn an_aborted_press_does_not_linger_to_make_a_later_drag_a_click() {
        use Button::{Cancel, Confirm};
        // A plain click.
        let mut origin = PressOrigin::default();
        origin.down_on(Confirm);
        assert!(origin.up_on(Confirm));
        // ...counts once: the release took the origin.
        assert!(!origin.up_on(Confirm));
        // The press on Delete is dragged off and released elsewhere (the aborted press), then a press
        // on the card's title is dragged onto Delete: not a click.
        let mut origin = PressOrigin::default();
        origin.down_on(Confirm);
        origin.up_outside(Confirm);
        origin.down_elsewhere();
        assert!(!origin.up_on(Confirm), "press-away");
        // The same without a press in between: a release over Delete with no press behind it (the
        // aborted one was already forgotten by the release off the button).
        let mut origin = PressOrigin::default();
        origin.down_on(Confirm);
        origin.up_outside(Confirm);
        assert!(!origin.up_on(Confirm), "mouse-leave");
        // The press elsewhere alone clears an aborted press that nothing released (the pointer left
        // the window): the next press on the title and a drag onto Delete is not a click either.
        let mut origin = PressOrigin::default();
        origin.down_on(Confirm);
        origin.down_elsewhere();
        assert!(!origin.up_on(Confirm));
        // A press on one button released over the other is no answer.
        let mut origin = PressOrigin::default();
        origin.down_on(Cancel);
        assert!(!origin.up_on(Confirm));
        // A press, a press on a button again, and a click: the new press is the origin.
        let mut origin = PressOrigin::default();
        origin.down_elsewhere();
        origin.down_on(Cancel);
        assert!(origin.up_on(Cancel));
    }

    /// P6 review L10, the wiring: the root hears every press first (capture phase, before a button's
    /// own handler sets the origin) and clears it; a release off a button clears it; a button sets and
    /// takes it through the machine and nothing else touches the field.
    #[test]
    fn the_card_resets_the_press_origin_on_a_press_elsewhere_and_a_release_off_the_button() {
        let source = include_str!("space_forms.rs");
        let production = &source[..source.find("#[cfg(test)]").unwrap()];
        let squash = |from: &str, to: &str| -> String {
            let at = production.find(from).unwrap_or_else(|| panic!("{from}"));
            let rest = &production[at..];
            rest[..rest.find(to).unwrap_or(rest.len())]
                .split_whitespace()
                .collect()
        };
        let render = squash("impl Render for CardView", "// The Icon card");
        let capture = render
            .find(".capture_any_mouse_down(")
            .expect("the root must hear every press first");
        let root = &render[capture..];
        assert!(
            root[..root.find(".on_mouse_down(").unwrap_or(root.len())]
                .contains("this.pressed.down_elsewhere()"),
            "{render}"
        );
        let pill = squash("    fn pill(&self", "    /// The two-choice switch");
        assert!(pill.contains("this.pressed.down_on(button)"), "{pill}");
        assert!(pill.contains("this.pressed.up_on(button)"), "{pill}");
        let out = pill
            .find(".on_mouse_up_out(MouseButton::Left,")
            .expect("release off the button");
        assert!(
            pill[out..].contains("this.pressed.up_outside(button)"),
            "{pill}"
        );
        // No other writer of the field.
        assert_eq!(production.matches("this.pressed").count(), 4);
        assert!(!production.contains("this.pressed = "));
    }

    /// The bug that made every card unanswerable by the mouse: a card has TWO buttons and one press
    /// origin. GPUI runs each button's "release outside" listener (capture phase) BEFORE the "release
    /// over" listener of the button under the pointer (bubble phase), so a release over Cancel first
    /// told Delete "the release was outside you". Delete's `up_outside` wiped the press that began on
    /// Cancel, and the release over Cancel then found no press behind it: no click ever counted.
    /// This replays GPUI's order for both buttons.
    #[test]
    fn a_release_outside_one_button_does_not_erase_a_press_on_the_other() {
        use Button::{Cancel, Confirm};
        // GPUI's order for one release: every button the pointer is not over hears "outside" first
        // (capture), then the button it is over hears "over" (bubble).
        let release = |origin: &mut PressOrigin, over: Option<Button>| -> bool {
            for b in [Cancel, Confirm] {
                if over != Some(b) {
                    origin.up_outside(b);
                }
            }
            over.is_some_and(|b| origin.up_on(b))
        };
        for button in [Cancel, Confirm] {
            // Press and release on the same button: a click, whichever button it is.
            let mut origin = PressOrigin::default();
            origin.down_on(button);
            assert!(release(&mut origin, Some(button)), "{button:?}");
            // Press on it, release off every button (the card's padding, the page): not a click,
            // and nothing is left behind for a later drag.
            let mut origin = PressOrigin::default();
            origin.down_on(button);
            assert!(!release(&mut origin, None), "{button:?} released away");
            assert!(!origin.up_on(button), "{button:?} left a press behind");
        }
        // Press on one, release over the other: not a click on either.
        let mut origin = PressOrigin::default();
        origin.down_on(Cancel);
        assert!(!release(&mut origin, Some(Confirm)));
        let mut origin = PressOrigin::default();
        origin.down_on(Confirm);
        assert!(!release(&mut origin, Some(Cancel)));
    }

    #[test]
    fn a_release_counts_only_where_the_press_began() {
        assert!(release_counts(Some(Button::Confirm), Button::Confirm));
        assert!(release_counts(Some(Button::Cancel), Button::Cancel));
        // The press began elsewhere (a menu row, the card's padding): no press seen on a button.
        assert!(!release_counts(None, Button::Confirm));
        assert!(!release_counts(None, Button::Cancel));
        // Began on one button, ended on the other.
        assert!(!release_counts(Some(Button::Cancel), Button::Confirm));
        assert!(!release_counts(Some(Button::Confirm), Button::Cancel));
    }

    /// L3: the second press of a double click does not choose an icon.
    #[test]
    fn the_second_press_of_a_double_click_picks_no_icon() {
        assert!(cell_press_counts(1));
        assert!(!cell_press_counts(2));
        assert!(!cell_press_counts(3));
    }

    /// The two deletes ask a question: no field (a field would make Return submit through the
    /// input, and "Return presses Cancel" would not apply).
    #[test]
    fn a_delete_card_has_no_field() {
        let st = state(1, &[("personal", "Personal"), ("p2", "Work")]);
        for card in [
            Card::DeleteSpace(SpaceId::from_raw(2)),
            Card::DeleteProfile(ProfileId::parse("p2").unwrap()),
        ] {
            let spec = spec(&card, &st).unwrap();
            assert!(spec.field.is_none(), "{card:?}");
            assert_eq!(spec.confirm, Some("Delete"));
        }
    }

    // ---- L4: a card answers for what it was opened about --------------------------------------

    /// A Delete card opened for space 3 ("Banking"), then space 3 is deleted and another space
    /// takes its id (`SpaceId::next_after` is the highest plus one): the card must not run.
    #[test]
    fn a_stale_delete_card_is_not_current_when_the_id_is_reused() {
        let st = state(1, &[]);
        let card = Card::DeleteSpace(SpaceId::from_raw(3));
        let opened = subject(&card, &st);
        assert_eq!(
            opened,
            Some(Subject::Space(SpaceId::from_raw(3), "Banking".to_owned()))
        );
        assert!(card_is_current(&card, &opened, &st), "nothing changed");
        // Space 3 went and a new space took the id.
        let mut reused = st.clone();
        reused.spaces = Spaces::from_parts(
            vec![
                space(1, "Personal", "🏠", true),
                space(2, "Work", "💼", true),
                space(3, "Reading", "📚", true),
            ],
            SpaceId::from_raw(1),
        );
        assert!(!card_is_current(&card, &opened, &reused));
        // It went and nothing took its id.
        let mut gone = st.clone();
        gone.spaces = Spaces::from_parts(
            vec![
                space(1, "Personal", "🏠", true),
                space(2, "Work", "💼", true),
            ],
            SpaceId::from_raw(1),
        );
        assert!(!card_is_current(&card, &opened, &gone));
        // Renamed since it was opened: the person did not see this name.
        let mut renamed = st.clone();
        renamed.spaces = Spaces::from_parts(
            vec![
                space(1, "Personal", "🏠", true),
                space(2, "Work", "💼", true),
                space(3, "Savings", "🏢", false),
            ],
            SpaceId::from_raw(1),
        );
        assert!(!card_is_current(&card, &opened, &renamed));
    }

    #[test]
    fn a_stale_profile_card_is_not_current_either() {
        let st = state(1, &[("personal", "Personal"), ("p2", "Work")]);
        let card = Card::DeleteProfile(ProfileId::parse("p2").unwrap());
        let opened = subject(&card, &st);
        assert_eq!(
            opened,
            Some(Subject::Profile(
                ProfileId::parse("p2").unwrap(),
                "Work".to_owned()
            ))
        );
        assert!(card_is_current(&card, &opened, &st));
        let mut other = st.clone();
        other.profiles = Profiles::from_parts(
            vec![
                Profile {
                    id: ProfileId::personal(),
                    name: "Personal".to_owned(),
                },
                Profile {
                    id: ProfileId::parse("p2").unwrap(),
                    name: "Play".to_owned(),
                },
            ],
            ProfileId::personal(),
        );
        assert!(!card_is_current(&card, &opened, &other));
        // The cards that make something new have no subject and are always current (while they
        // can be opened at all).
        assert_eq!(subject(&Card::NewSpace, &st), None);
        assert!(card_is_current(&Card::NewSpace, &None, &st));
        assert!(card_is_current(&Card::NewProfile, &None, &st));
    }

    #[test]
    fn a_menu_row_is_current_only_while_what_it_names_is_there() {
        let st = state(1, &[("personal", "Personal"), ("p2", "Work")]);
        assert!(action_is_current(&Action::Enter(SpaceId::from_raw(2)), &st));
        assert!(!action_is_current(
            &Action::Enter(SpaceId::from_raw(9)),
            &st
        ));
        assert!(action_is_current(
            &Action::Move {
                space: SpaceId::from_raw(3),
                to: 0
            },
            &st
        ));
        assert!(!action_is_current(
            &Action::Move {
                space: SpaceId::from_raw(9),
                to: 0
            },
            &st
        ));
        assert!(action_is_current(
            &Action::SwitchProfile(ProfileId::parse("p2").unwrap()),
            &st
        ));
        assert!(!action_is_current(
            &Action::SwitchProfile(ProfileId::parse("p9").unwrap()),
            &st
        ));
        assert!(action_is_current(&Action::Open(Card::NewSpace), &st));
        assert!(!action_is_current(
            &Action::Open(Card::DeleteSpace(SpaceId::FIRST)),
            &st
        ));
    }

    // ---- the bar's items open the foot's cards --------------------------------------------------

    #[test]
    fn a_menu_item_opens_the_card_the_foot_opens_for_the_current_space_or_profile() {
        let mut st = state(2, &[("personal", "Personal"), ("p2", "Work")]);
        assert_eq!(card_for(CardKind::NewSpace, &st), Card::NewSpace);
        assert_eq!(card_for(CardKind::NewProfile, &st), Card::NewProfile);
        // The current space is Work (2), the current profile Personal.
        assert_eq!(
            card_for(CardKind::RenameSpace, &st),
            Card::RenameSpace(SpaceId::from_raw(2))
        );
        assert_eq!(
            card_for(CardKind::RenameProfile, &st),
            Card::RenameProfile(ProfileId::personal())
        );
        // On another profile the delete card is the foot's own for it...
        st.profiles =
            Profiles::from_parts(st.profiles.list().to_vec(), ProfileId::parse("p2").unwrap());
        let delete = card_for(CardKind::DeleteProfile, &st);
        assert_eq!(delete, Card::DeleteProfile(ProfileId::parse("p2").unwrap()));
        assert!(spec(&delete, &st).is_some());
        // ...and the profile menu of the foot offers exactly that card.
        assert!(actions(&profile_menu(&st)).contains(&Action::Open(delete)));
        // On Personal there is no delete card at all (`spec` refuses it): the item opens nothing.
        let personal = state(1, &[("personal", "Personal"), ("p2", "Work")]);
        assert_eq!(
            spec(&card_for(CardKind::DeleteProfile, &personal), &personal),
            None
        );
        // The foot's space menu offers the rename card of the space it is for.
        let work = SpaceId::from_raw(2);
        assert!(
            actions(&crate::ui::space_menu::rows(&st, work))
                .contains(&Action::Open(card_for(CardKind::RenameSpace, &st)))
        );
    }

    // ---- L2: the filled button's hover ----------------------------------------------------------

    /// The relative luminance of `c` (sRGB, WCAG), for the contrast under the pointer.
    fn luminance(c: Rgba) -> f32 {
        let lin = |v: f32| {
            if v <= 0.03928 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * lin(c.r) + 0.7152 * lin(c.g) + 0.0722 * lin(c.b)
    }

    fn contrast(a: Rgba, b: Rgba) -> f32 {
        let (hi, lo) = (
            luminance(a).max(luminance(b)),
            luminance(a).min(luminance(b)),
        );
        (hi + 0.05) / (lo + 0.05)
    }

    /// Create and Rename are white on the accent. Under the pointer they must stay readable: the
    /// old hover was the sidebar's light grey (white on 0xe4e4e8, 1.3 to 1) in light appearance.
    #[test]
    fn the_filled_button_stays_readable_under_the_pointer_in_both_appearances() {
        for dark in [false, true] {
            let theme = Theme::new(dark);
            let (ink, _, fill) = Tone::Filled.colours(theme);
            let fill = fill.unwrap();
            let hover = Tone::Filled.hover(theme);
            assert_ne!(hover, theme.tab_hover, "dark {dark}");
            assert!(
                contrast(ink, hover) >= contrast(ink, fill),
                "dark {dark}: {} then {}",
                contrast(ink, fill),
                contrast(ink, hover)
            );
            assert!(
                contrast(ink, hover) >= 3.,
                "dark {dark}: {}",
                contrast(ink, hover)
            );
            // It is a visible change, not the same colour.
            assert_ne!(hover, fill);
            // The others still take the sidebar's hover grey.
            for tone in [Tone::Plain, Tone::Default, Tone::Danger] {
                assert_eq!(tone.hover(theme), theme.tab_hover);
            }
        }
    }

    // ---- M1 (source): a press on the card's chrome leaves the keyboard on the field ----------------

    /// GPUI gives the keyboard to the nearest focusable element a press lands in, unless
    /// `prevent_default` was called: the card's root is one, so the root must stop it and take the
    /// keyboard back to the field. A source-level check (no window in a test): the root's mouse-down
    /// does both, and each handler that changes the card's state after a press (the switch, the
    /// icon button) is under that root.
    #[test]
    fn the_card_root_keeps_the_keyboard_on_the_field_when_its_chrome_is_pressed() {
        let source = include_str!("space_forms.rs");
        let render = between(source, "impl Render for CardView", "// The Icon card");
        let root = between(render, "let root = div()", ".flex()");
        assert!(root.contains(".on_mouse_down("), "{root}");
        assert!(root.contains("window.prevent_default()"), "{root}");
        assert!(root.contains("this.take_keyboard(window, cx)"), "{root}");
        // The switch's options end in a card-level press (they do not stop it).
        let switch = between(source, "fn switch(", "/// The 6 by 4 grid");
        assert!(!switch.contains("stop_propagation"), "{switch}");
    }

    /// M2: the profile menu's actions are the pinned rows, the profiles the scrolling ones, and
    /// the pinned rows are the last (the scroll area's indices are the rows' own).
    #[test]
    fn the_profile_menus_actions_are_pinned_under_its_list() {
        let mut st = state(1, &[("personal", "Personal"), ("p2", "Work")]);
        st.profiles =
            Profiles::from_parts(st.profiles.list().to_vec(), ProfileId::parse("p2").unwrap());
        let menu = profile_menu(&st);
        let pinned: Vec<&str> = menu
            .iter()
            .filter(|r| r.pinned)
            .map(|r| r.label.as_str())
            .collect();
        assert_eq!(
            pinned,
            [
                "",
                "New Profile\u{2026}",
                "Rename Profile\u{2026}",
                "Delete Profile\u{2026}"
            ]
        );
        let first_pinned = menu.iter().position(|r| r.pinned).unwrap();
        assert!(
            menu[first_pinned..].iter().all(|r| r.pinned),
            "pinned rows are the last"
        );
        assert!(menu[..first_pinned].iter().all(|r| !r.pinned));
        assert_eq!(first_pinned, 2, "the two profiles scroll");
    }

    /// 16 profiles in a 500 pt window (at the limit the menu has no `New Profile…` row: three pinned
    /// rows, the rule and Rename and Delete): the actions are in reach.
    #[test]
    fn sixteen_profiles_leave_the_actions_in_reach_in_a_small_window() {
        use crate::ui::popover::{fit, max_height};
        let profiles: Vec<(String, String)> = (1..=16)
            .map(|n| {
                (
                    if n == 1 {
                        "personal".to_owned()
                    } else {
                        format!("p{n}")
                    },
                    format!("Profile {n}"),
                )
            })
            .collect();
        let pairs: Vec<(&str, &str)> = profiles
            .iter()
            .map(|(a, b)| (a.as_str(), b.as_str()))
            .collect();
        let mut st = state(1, &pairs);
        st.profiles =
            Profiles::from_parts(st.profiles.list().to_vec(), ProfileId::parse("p2").unwrap());
        let menu = profile_menu(&st);
        let f = fit(&menu, max_height(500., 42.));
        assert!(f.scrolls);
        let pinned_h: f32 = menu.iter().filter(|r| r.pinned).map(|r| r.height()).sum();
        // What the panel draws never exceeds its room, with every action inside it.
        assert!(2. + 8. + f.scroll_max + pinned_h <= max_height(500., 42.) + 0.001);
        assert_eq!(f.scrolling_rows, 16);
    }
    // ---- P5 review M2: the limits ------------------------------------------------------------

    /// With 32 spaces nothing offers one more (the space menu says so in a line, the notice bar says
    /// why: see `foot` and `window`), and with 16 profiles the profile menu has no `New Profile…`
    /// row, and says so in one.
    #[test]
    fn at_the_limits_no_card_for_one_more_is_offered() {
        let mut st = state(1, &[("personal", "Personal"), ("p2", "Work")]);
        assert!(!at_space_cap(&st) && !at_profile_cap(&st));
        // The rows of the profile menu: a `New Profile…` while there is room...
        assert!(labels(&profile_menu(&st)).contains(&"New Profile\u{2026}".to_owned()));
        // ...and none at 16 (Rename and Delete stay).
        let many: Vec<Profile> = std::iter::once(("personal".to_owned(), "Personal".to_owned()))
            .chain((2..=PROFILE_CAP).map(|n| (format!("p{n}"), format!("Profile {n}"))))
            .map(|(id, name)| Profile {
                id: ProfileId::parse(&id).unwrap(),
                name,
            })
            .collect();
        assert_eq!(many.len(), 16);
        st.profiles = Profiles::from_parts(many, ProfileId::parse("p2").unwrap());
        assert!(at_profile_cap(&st));
        let labels = labels(&profile_menu(&st));
        assert!(
            !labels.contains(&"New Profile\u{2026}".to_owned()),
            "{labels:?}"
        );
        assert!(labels.contains(&"Rename Profile\u{2026}".to_owned()));
        assert!(labels.contains(&"Delete Profile\u{2026}".to_owned()));
        // 32 spaces is full, 31 is not.
        let list = |n: u64| -> Vec<Space> {
            (1..=n)
                .map(|k| space(k, &format!("S{k}"), "🏠", true))
                .collect()
        };
        st.spaces = Spaces::from_parts(list(31), SpaceId::FIRST);
        assert!(!at_space_cap(&st));
        st.spaces = Spaces::from_parts(list(32), SpaceId::FIRST);
        assert!(at_space_cap(&st));
        assert_eq!((SPACE_CAP, PROFILE_CAP), (32, 16));
        // The bar's items say so instead of opening a card that cannot succeed.
        assert_eq!(cap_notice(CardKind::NewSpace, &st), Some(spaces_full()));
        assert_eq!(cap_notice(CardKind::NewProfile, &st), Some(profiles_full()));
        for kind in [
            CardKind::RenameSpace,
            CardKind::RenameProfile,
            CardKind::DeleteProfile,
        ] {
            assert_eq!(cap_notice(kind, &st), None, "{kind:?}");
        }
        st.spaces = Spaces::from_parts(list(5), SpaceId::FIRST);
        st.profiles = Profiles::from_parts(
            vec![Profile {
                id: ProfileId::personal(),
                name: "Personal".to_owned(),
            }],
            ProfileId::personal(),
        );
        assert_eq!(cap_notice(CardKind::NewSpace, &st), None);
        assert_eq!(cap_notice(CardKind::NewProfile, &st), None);
    }

    // ---- P5 review L5: what a profile card says happens ---------------------------------------

    #[test]
    fn the_profile_cards_say_emblem_switches_profile_and_stops_downloads() {
        let st = state(1, &[("personal", "Home"), ("p2", "Work")]);
        let new = spec(&Card::NewProfile, &st).unwrap();
        assert_eq!(
            new.after.as_deref(),
            Some("Emblem switches to the new profile and stops running downloads.")
        );
        // The delete card names the profile the engine enters: Personal, under whatever name it
        // has been given.
        let delete = spec(&Card::DeleteProfile(ProfileId::parse("p2").unwrap()), &st).unwrap();
        assert_eq!(
            delete.after.as_deref(),
            Some("Emblem switches to Home and stops running downloads.")
        );
        assert_eq!(
            delete_profile_switches("Personal"),
            "Emblem switches to Personal and stops running downloads."
        );
        // The cards that do not leave the profile say nothing of it.
        for card in [
            Card::NewSpace,
            Card::RenameSpace(SpaceId::FIRST),
            Card::DeleteSpace(SpaceId::from_raw(2)),
            Card::RenameProfile(ProfileId::parse("p2").unwrap()),
        ] {
            assert_eq!(spec(&card, &st).unwrap().after, None, "{card:?}");
        }
    }

    // ---- P5 review M3: the keyboard on a card -------------------------------------------------

    /// The Tab order is the one the review asked for, per card: name field, icon button, colour row
    /// (P6), sign-in switch, Cancel, confirm. A card has a name field exactly when `spec` gives it
    /// one, and a colour row exactly when `spec` gives it a colour.
    #[test]
    fn the_tab_order_of_each_card() {
        use Control::*;
        let st = state(1, &[("personal", "Personal"), ("p2", "Work")]);
        assert_eq!(
            controls(&Card::NewSpace, true),
            [Name, Icon, Colour, Switch, Cancel, Confirm]
        );
        assert_eq!(controls(&Card::NewProfile, true), [Name, Cancel, Confirm]);
        assert_eq!(
            controls(&Card::RenameSpace(SpaceId::FIRST), true),
            [Name, Colour, Cancel, Confirm]
        );
        assert_eq!(
            controls(&Card::SpaceColour(SpaceId::FIRST), true),
            [Colour, Cancel, Confirm]
        );
        assert_eq!(
            controls(&Card::RenameProfile(ProfileId::parse("p2").unwrap()), true),
            [Name, Cancel, Confirm]
        );
        // A question: Cancel, then the delete itself, so the keyboard can reach it.
        for card in [
            Card::DeleteSpace(SpaceId::from_raw(2)),
            Card::DeleteProfile(ProfileId::parse("p2").unwrap()),
        ] {
            assert_eq!(controls(&card, true), [Cancel, Confirm], "{card:?}");
        }
        // The grid has nothing to stop on.
        assert_eq!(controls(&Card::Icons(SpaceId::FIRST), true), []);
        // A Create that cannot be pressed is not stopped on.
        assert_eq!(
            controls(&Card::NewSpace, false),
            [Name, Icon, Colour, Switch, Cancel]
        );
        // `has_field` is the spec's field, for every card.
        for card in every_card() {
            assert_eq!(
                has_field(&card),
                spec(&card, &st).unwrap().field.is_some(),
                "{card:?}"
            );
            assert_eq!(
                controls(&card, true).contains(&Name),
                has_field(&card),
                "{card:?}"
            );
            assert_eq!(
                controls(&card, true).contains(&Colour),
                spec(&card, &st).unwrap().accent.is_some(),
                "{card:?}: the colour row is there exactly when the spec has a colour"
            );
        }
    }

    #[test]
    fn tab_and_shift_tab_walk_the_controls_and_wrap() {
        use Control::*;
        let order = controls(&Card::NewSpace, true);
        let mut at = Some(Name);
        let mut seen = Vec::new();
        for _ in 0..6 {
            at = tab_to(&order, at, false);
            seen.push(at.unwrap());
        }
        assert_eq!(
            seen,
            [Icon, Colour, Switch, Cancel, Confirm, Name],
            "forwards, wrapping"
        );
        let mut back = Vec::new();
        for _ in 0..6 {
            at = tab_to(&order, at, true);
            back.push(at.unwrap());
        }
        assert_eq!(
            back,
            [Confirm, Cancel, Switch, Colour, Icon, Name],
            "backwards, wrapping"
        );
        // With nothing focused (a question just opened): forwards is the first, backwards the last.
        let question = controls(&Card::DeleteSpace(SpaceId::from_raw(2)), true);
        assert_eq!(tab_to(&question, None, false), Some(Cancel));
        assert_eq!(tab_to(&question, None, true), Some(Confirm));
        assert_eq!(tab_to(&question, Some(Cancel), false), Some(Confirm));
        assert_eq!(tab_to(&question, Some(Confirm), false), Some(Cancel));
        // A control the card does not have is the same as none; no controls, no stop.
        assert_eq!(tab_to(&question, Some(Switch), false), Some(Cancel));
        assert_eq!(tab_to(&[], None, false), None);
    }

    /// A delete card opens with no control focused, so Return is its default, Cancel; a name card
    /// opens with the keyboard in the name, and the Colour card on its row of swatches.
    #[test]
    fn a_delete_card_opens_on_no_control_and_a_name_card_on_the_name() {
        for card in every_card() {
            let want = if has_field(&card) {
                Some(Control::Name)
            } else if matches!(card, Card::SpaceColour(_)) {
                Some(Control::Colour)
            } else {
                None
            };
            assert_eq!(first_focus(&card), want, "{card:?}");
        }
    }

    /// Return and Space press the focused control; Esc closes; Tab moves. Return with nothing
    /// focused on a delete is Cancel (never the delete); in the name field Return and Space are
    /// the field's.
    #[test]
    fn return_and_space_press_the_focused_control_and_a_delete_defaults_to_cancel() {
        use Control::*;
        let delete = Card::DeleteProfile(ProfileId::parse("p2").unwrap());
        let act = |card: &Card, at, key, shift, enabled| key_act(card, at, key, shift, enabled);
        // Return on the card, no control focused: Cancel; Space then does nothing.
        assert_eq!(
            act(&delete, None, "enter", false, true),
            Act::Press(Button::Cancel)
        );
        assert_eq!(act(&delete, None, "space", false, true), Act::Pass);
        // A person who Tabs twice reaches Delete and presses it with either key.
        let order = controls(&delete, true);
        let first = tab_to(&order, None, false);
        let second = tab_to(&order, first, false);
        assert_eq!((first, second), (Some(Cancel), Some(Confirm)));
        for key in ["enter", "space"] {
            assert_eq!(
                act(&delete, first, key, false, true),
                Act::Press(Button::Cancel)
            );
            assert_eq!(
                act(&delete, second, key, false, true),
                Act::Press(Button::Confirm)
            );
        }
        // On a name card: the field keeps both keys, the other controls act.
        let new = Card::NewSpace;
        for key in ["enter", "space"] {
            assert_eq!(act(&new, Some(Name), key, false, true), Act::Pass, "{key}");
            assert_eq!(act(&new, Some(Icon), key, false, true), Act::OpenIcons);
            assert_eq!(act(&new, Some(Switch), key, false, true), Act::Toggle);
            assert_eq!(
                act(&new, Some(Cancel), key, false, true),
                Act::Press(Button::Cancel)
            );
            assert_eq!(
                act(&new, Some(Confirm), key, false, true),
                Act::Press(Button::Confirm)
            );
        }
        // A Create that cannot be pressed (the name is refused) is not pressed.
        assert_eq!(act(&new, Some(Confirm), "enter", false, false), Act::Pass);
        // Left and Right choose on the switch, and only there.
        assert_eq!(
            act(&new, Some(Switch), "left", false, true),
            Act::Choose { shared: true }
        );
        assert_eq!(
            act(&new, Some(Switch), "right", false, true),
            Act::Choose { shared: false }
        );
        assert_eq!(act(&new, Some(Name), "left", false, true), Act::Pass);
        // Esc and Tab, from anywhere (Shift-Tab goes back).
        for at in [None, Some(Name), Some(Switch), Some(Confirm)] {
            assert_eq!(act(&new, at, "escape", false, true), Act::Escape);
            assert_eq!(act(&new, at, "tab", false, true), Act::Tab { back: false });
            assert_eq!(act(&new, at, "tab", true, true), Act::Tab { back: true });
            assert_eq!(act(&new, at, "x", false, true), Act::Pass);
        }
    }

    /// Whatever the control and the key, a delete is only ever pressed by a key on its own button:
    /// Return and Space anywhere else never confirm a destructive card.
    #[test]
    fn no_key_confirms_a_delete_except_on_its_own_button() {
        use Control::*;
        for card in every_card().into_iter().filter(Card::destructive) {
            for at in [
                None,
                Some(Name),
                Some(Icon),
                Some(Colour),
                Some(Switch),
                Some(Cancel),
                Some(Confirm),
            ] {
                for key in ["enter", "space", "tab", "left", "right", "escape", "x"] {
                    let act = key_act(&card, at, key, false, true);
                    if act == Act::Press(Button::Confirm) {
                        assert_eq!(at, Some(Confirm), "{card:?} {key}");
                        assert!(key == "enter" || key == "space");
                    }
                }
            }
        }
    }

    // ---- P6 C: the colour row (swatches) --------------------------------------------------------

    fn tinted_state() -> BrowserState {
        let mut st = state(1, &[]);
        // Personal 0, Work 3 (Olive), Banking 1 (Maroon): the next free colour is 2.
        let space = |id: u64, name: &str, accent: u8| Space {
            accent,
            ..space(id, name, "💼", true)
        };
        st.spaces = Spaces::from_parts(
            vec![
                space(1, "Personal", 0),
                space(2, "Work", 3),
                space(3, "Banking", 1),
            ],
            SpaceId::FIRST,
        );
        st
    }

    /// The three cards with the row start on a colour: New Space on the next free one, Rename and the
    /// Colour card on the space's own; no other card has a colour, and a space that is gone has no card.
    #[test]
    fn the_cards_with_the_colour_row_start_on_the_right_colour() {
        let st = tinted_state();
        let accent = |card: &Card| spec(card, &st).and_then(|s| s.accent);
        assert_eq!(accent(&Card::NewSpace), Some(2), "the next free colour");
        assert_eq!(accent(&Card::RenameSpace(SpaceId::from_raw(2))), Some(3));
        assert_eq!(accent(&Card::SpaceColour(SpaceId::from_raw(3))), Some(1));
        for card in every_card() {
            let has = matches!(
                card,
                Card::NewSpace | Card::RenameSpace(_) | Card::SpaceColour(_)
            );
            assert_eq!(accent(&card).is_some(), has, "{card:?}");
        }
        assert_eq!(spec(&Card::SpaceColour(SpaceId::from_raw(9)), &st), None);
        let colour = spec(&Card::SpaceColour(SpaceId::from_raw(2)), &st).unwrap();
        assert_eq!(
            (
                colour.title.as_str(),
                colour.confirm,
                colour.field.is_none()
            ),
            ("Colour", Some("Set"), true)
        );
        assert_eq!(colour.link, None);
    }

    /// The Colour card is about a space by id and name, like Rename and Icon: a stale one asks nothing.
    #[test]
    fn the_colour_card_is_about_a_space_by_id_and_name() {
        let st = tinted_state();
        let card = Card::SpaceColour(SpaceId::from_raw(2));
        let opened = subject(&card, &st);
        assert_eq!(
            opened,
            Some(Subject::Space(SpaceId::from_raw(2), "Work".to_owned()))
        );
        assert!(card_is_current(&card, &opened, &st));
        let mut renamed = st.clone();
        renamed.spaces = Spaces::from_parts(
            renamed
                .spaces
                .list()
                .iter()
                .cloned()
                .map(|mut s| {
                    if s.id == SpaceId::from_raw(2) {
                        s.name = "Job".to_owned();
                    }
                    s
                })
                .collect(),
            SpaceId::FIRST,
        );
        assert!(!card_is_current(&card, &opened, &renamed));
        // The space deleted: the card has nothing to ask.
        let mut gone = st.clone();
        gone.spaces = Spaces::from_parts(
            st.spaces
                .list()
                .iter()
                .filter(|s| s.id != SpaceId::from_raw(2))
                .cloned()
                .collect(),
            SpaceId::FIRST,
        );
        assert!(!card_is_current(&card, &opened, &gone));
    }

    /// What each card sends with its answer: Create the colour chosen, Rename only a colour that
    /// changed, the Colour card `space.setAccent`, and no other card a colour.
    #[test]
    fn a_card_sends_the_colour_it_asks_for() {
        let new = super::command_for(&Card::NewSpace, "Work", "💼", true, Some(5)).unwrap();
        assert_eq!(new.id, "space.new");
        assert_eq!(
            new.params,
            json!({ "name": "Work", "icon": "💼", "sharesSignIns": true, "accent": 5 })
        );
        let two = SpaceId::from_raw(2);
        let rename = super::command_for(&Card::RenameSpace(two), "Job", "", true, Some(6)).unwrap();
        assert_eq!(rename.id, "space.rename");
        assert_eq!(
            rename.params,
            json!({ "space": 2, "name": "Job", "accent": 6 })
        );
        // No colour asked: the rename is what it was in P5.
        let plain = super::command_for(&Card::RenameSpace(two), "Job", "", true, None).unwrap();
        assert_eq!(plain.params, json!({ "space": 2, "name": "Job" }));
        let colour = super::command_for(&Card::SpaceColour(two), "", "", true, Some(4)).unwrap();
        assert_eq!(colour.id, "space.setAccent");
        assert_eq!(colour.params, json!({ "space": 2, "accent": 4 }));
        // A colour card needs no name: it never fails on one.
        assert!(super::command_for(&Card::SpaceColour(two), "  ", "", true, Some(0)).is_ok());
        // The cards without a row ignore a colour handed to them.
        for card in [
            Card::Icons(two),
            Card::DeleteSpace(two),
            Card::NewProfile,
            Card::DeleteProfile(ProfileId::parse("p2").unwrap()),
        ] {
            let with = super::command_for(&card, "Name", "💼", true, Some(3)).unwrap();
            assert!(with.params.get("accent").is_none(), "{card:?}: {with:?}");
        }
    }

    #[test]
    fn rename_asks_for_a_colour_only_when_it_changed() {
        let two = SpaceId::from_raw(2);
        assert_eq!(accent_asked(&Card::RenameSpace(two), 3, Some(3)), None);
        assert_eq!(accent_asked(&Card::RenameSpace(two), 5, Some(3)), Some(5));
        assert_eq!(
            accent_asked(&Card::NewSpace, 2, Some(2)),
            Some(2),
            "Create always sends it"
        );
        assert_eq!(accent_asked(&Card::SpaceColour(two), 3, Some(3)), Some(3));
        for card in [
            Card::Icons(two),
            Card::DeleteSpace(two),
            Card::NewProfile,
            Card::RenameProfile(ProfileId::personal()),
            Card::DeleteProfile(ProfileId::parse("p2").unwrap()),
        ] {
            assert_eq!(accent_asked(&card, 4, None), None, "{card:?}");
        }
    }

    /// Left and Right step along the swatches on the row and nowhere else, Space and Return go to the
    /// next on the row, and the row's stop is between the icon button and the switch.
    #[test]
    fn the_colour_row_reads_arrows_space_and_return_and_only_when_it_has_the_keyboard() {
        use Control::*;
        let new = Card::NewSpace;
        let act = |card: &Card, at, key| key_act(card, at, key, false, true);
        assert_eq!(act(&new, Some(Colour), "left"), Act::Colour(Step::Back));
        assert_eq!(act(&new, Some(Colour), "right"), Act::Colour(Step::Forward));
        for key in ["enter", "space"] {
            assert_eq!(
                act(&new, Some(Colour), key),
                Act::Colour(Step::Cycle),
                "{key}"
            );
            // The same keys elsewhere do what they did before.
            assert_eq!(act(&new, Some(Icon), key), Act::OpenIcons);
            assert_eq!(act(&new, Some(Switch), key), Act::Toggle);
            assert_eq!(act(&new, Some(Name), key), Act::Pass);
        }
        for at in [None, Some(Name), Some(Icon), Some(Cancel), Some(Confirm)] {
            assert_eq!(act(&new, at, "left"), Act::Pass, "{at:?}");
            assert_eq!(act(&new, at, "right"), Act::Pass, "{at:?}");
        }
        // The Colour card and Rename read it the same way; Esc and Tab from the row as from anywhere.
        let two = SpaceId::from_raw(2);
        for card in [Card::SpaceColour(two), Card::RenameSpace(two)] {
            assert_eq!(
                act(&card, Some(Colour), "right"),
                Act::Colour(Step::Forward)
            );
            assert_eq!(act(&card, Some(Colour), "escape"), Act::Escape);
            assert_eq!(act(&card, Some(Colour), "tab"), Act::Tab { back: false });
        }
        // Return with no control focused on the Colour card sets the colour (its default is Set).
        assert_eq!(
            act(&Card::SpaceColour(two), None, "enter"),
            Act::Press(Button::Confirm)
        );
        // And with the keyboard on its row, which is where it opens: Return sets the colour shown
        // (the card has nothing else to press), Space goes to the next swatch. On a form, where the
        // row is one control among others, Return goes to the next swatch as it toggles the switch.
        let card = Card::SpaceColour(two);
        assert_eq!(
            act(&card, Some(Colour), "enter"),
            Act::Press(Button::Confirm)
        );
        assert_eq!(act(&card, Some(Colour), "space"), Act::Colour(Step::Cycle));
        assert_eq!(
            act(&Card::RenameSpace(two), Some(Colour), "enter"),
            Act::Colour(Step::Cycle)
        );
        // Tab from the icon button lands on the row, and from the row on the switch (New Space);
        // Shift-Tab walks it back.
        let order = controls(&new, true);
        assert_eq!(tab_to(&order, Some(Icon), false), Some(Colour));
        assert_eq!(tab_to(&order, Some(Colour), false), Some(Switch));
        assert_eq!(tab_to(&order, Some(Colour), true), Some(Icon));
        assert_eq!(tab_to(&order, Some(Switch), true), Some(Colour));
        // Rename: the name, the row, then the buttons.
        let rename = controls(&Card::RenameSpace(two), true);
        assert_eq!(tab_to(&rename, Some(Name), false), Some(Colour));
        assert_eq!(tab_to(&rename, Some(Colour), false), Some(Cancel));
    }

    #[test]
    fn the_colour_steps_stop_at_the_ends_except_the_cycle() {
        use Step::*;
        assert_eq!(stepped_accent(0, Back), 0);
        assert_eq!(stepped_accent(5, Back), 4);
        assert_eq!(stepped_accent(7, Forward), 7);
        assert_eq!(stepped_accent(2, Forward), 3);
        assert_eq!(stepped_accent(7, Cycle), 0);
        assert_eq!(stepped_accent(0, Cycle), 1);
        // Eight steps of Cycle come back to where they began.
        let mut at = 3;
        for _ in 0..8 {
            at = stepped_accent(at, Cycle);
        }
        assert_eq!(at, 3);
        // One past the last (a bad spec) is taken as the last.
        assert_eq!(stepped_accent(200, Forward), 7);
        assert_eq!(stepped_accent(200, Back), 6);
        assert_eq!(stepped_accent(200, Cycle), 0);
    }

    /// Eight 22-point swatches make a row where the card is full width, and two rows of four where the
    /// sidebar has made it narrower: the row is never wider than the card's inside.
    #[test]
    fn the_swatches_fit_the_card_at_every_sidebar_width() {
        assert_eq!(SWATCH, 22.);
        assert_eq!(swatch_columns(CARD_W), 8);
        assert_eq!(swatch_row_w(8), 8. * 22. + 7. * 3.);
        assert_eq!(swatch_columns(164.), 4, "the narrowest sidebar's card");
        assert_eq!(swatch_columns(f32::NAN), 2);
        for sidebar in 180..=420 {
            let sidebar = f32::from(u16::try_from(sidebar).unwrap());
            let width = crate::ui::popover::width_for(CARD_W, sidebar);
            let columns = swatch_columns(width);
            assert!([8, 4, 2].contains(&columns), "{sidebar}: {columns}");
            let inside = width - 2. * pad_for(width) - 2.;
            assert!(
                swatch_row_w(columns) <= inside,
                "sidebar {sidebar}: {columns} swatches of {} in {inside}",
                swatch_row_w(columns)
            );
        }
    }

    /// Source level: a swatch changes nothing outside the card until the answer. The card has no way to
    /// run a command (no `Browser`, no `ui(` call, no `run(`): it only emits `CardEvent`s, and the
    /// colour reaches the engine in the one command a button sends.
    #[test]
    fn the_card_never_runs_a_command_itself_so_a_swatch_previews_nothing() {
        let production = include_str!("space_forms.rs");
        let production = &production[..production.find("#[cfg(test)]").unwrap()];
        for needle in [".ui(", "with_browser", "Engine", "execute("] {
            assert!(!production.contains(needle), "space_forms.rs has {needle}");
        }
        // The swatch handler only chooses (`chose_colour`), which only changes the card's own `accent`.
        let chose = between(production, "fn chose_colour", "\n    }");
        assert!(chose.contains("self.accent = "), "{chose}");
        assert!(!chose.contains("cx.emit(CardEvent::Run") && !chose.contains("Command::new"));
    }

    /// Source level: the card's answer is built from the colour it opened on (`spec.accent`) and the
    /// one chosen (`accent`) through `accent_asked`, so a rename that leaves the colour alone sends none.
    #[test]
    fn the_cards_verdict_asks_through_accent_asked_with_the_colour_it_opened_on() {
        let production = include_str!("space_forms.rs");
        let production = &production[..production.find("#[cfg(test)]").unwrap()];
        let verdict = between(production, "fn verdict", "\n    }");
        assert!(
            verdict.contains("accent_asked(&self.spec.card, self.accent, self.spec.accent)"),
            "{verdict}"
        );
    }

    /// The commands the three cards send are what the real engine accepts, and they do what the row
    /// showed: Create makes the space with the chosen colour (and with the next free one when it was
    /// left on what it showed), Rename changes the name and the colour together, a Rename that left the
    /// colour alone leaves it (even if a script changed it meanwhile), and the Colour card sets it.
    #[test]
    fn the_commands_of_the_cards_are_accepted_by_the_engine_and_set_the_colour() {
        use emblem_engine::{Call, Engine, Registry, cmds};
        use emblem_testkit::{FakeClock, FakeHost, FakeWeb};
        use std::sync::Arc;

        struct World {
            engine: Engine,
            web: FakeWeb,
            host: FakeHost,
        }
        impl World {
            fn run(&mut self, command: Command) {
                self.engine
                    .execute(
                        command.id,
                        command.params,
                        Call::ui(),
                        &mut self.web,
                        &mut self.host,
                    )
                    .unwrap();
            }
            fn accents(&self) -> Vec<u8> {
                self.engine
                    .snapshot()
                    .spaces
                    .list()
                    .iter()
                    .map(|s| s.accent)
                    .collect()
            }
            fn space(&self, id: u64) -> (String, u8) {
                let spaces = &self.engine.snapshot().spaces;
                let space = spaces.get(SpaceId::from_raw(id)).unwrap();
                (space.name.clone(), space.accent)
            }
        }
        let mut state = BrowserState::default();
        state.settings.flags.spaces = true;
        let mut w = World {
            engine: Engine::new(
                Registry::build(cmds::all()).unwrap(),
                state,
                Arc::new(FakeClock::new(0)),
            ),
            web: FakeWeb::new(),
            host: FakeHost::new(),
        };
        // New Space: the row starts on the next free colour (Maroon, 1) and Create sends it.
        let new = spec(&Card::NewSpace, w.engine.snapshot()).unwrap();
        assert_eq!(new.accent, Some(1));
        let asked = accent_asked(&Card::NewSpace, new.accent.unwrap(), new.accent);
        w.run(super::command_for(&Card::NewSpace, "Work", "💼", true, asked).unwrap());
        // A second one, on Blue (6) chosen in the row.
        let asked = accent_asked(&Card::NewSpace, 6, Some(2));
        w.run(super::command_for(&Card::NewSpace, "Play", "🎮", true, asked).unwrap());
        assert_eq!(w.accents(), [0, 1, 6]);
        // Rename Work (2) to Job on Violet (7): the card opened on 1.
        let rename = Card::RenameSpace(SpaceId::from_raw(2));
        let asked = accent_asked(&rename, 7, Some(1));
        w.run(super::command_for(&rename, "Job", "", true, asked).unwrap());
        assert_eq!(w.space(2), ("Job".to_owned(), 7));
        // A script gave it Teal while the Rename card was open; the card left the colour alone, so the
        // rename does not put the old one back.
        w.run(Command {
            id: "space.setAccent",
            params: json!({ "space": 2, "accent": 5 }),
        });
        let asked = accent_asked(&rename, 7, Some(7));
        w.run(super::command_for(&rename, "Work", "", true, asked).unwrap());
        assert_eq!(w.space(2), ("Work".to_owned(), 5));
        // The Colour card sets it.
        let colour = Card::SpaceColour(SpaceId::from_raw(2));
        let asked = accent_asked(&colour, 3, Some(5));
        w.run(super::command_for(&colour, "", "", true, asked).unwrap());
        assert_eq!(w.accents(), [0, 3, 6]);
    }
}
