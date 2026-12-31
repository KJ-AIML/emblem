//! Space commands: `space.new`, `space.rename`, `space.setIcon`, `space.setAccent` (P6), `space.move`,
//! `space.delete`, `space.enter`, `space.enterIndex`, `space.next`, `space.prev` and `tab.moveToSpace` (P5).
//!
//! The ids and params are the contract of the plan (`docs/emblem/2026-11-17-emblem-p5-spaces-profiles-plan.md`,
//! "Engine commands"). All are on `Surfaces::UI | SCRIPT` and answer `Unavailable` while the
//! `spaces` flag is off (`available`, as `pip.leave` does for its flag). `space.delete` is refused to a
//! script on a real world, as every delete is (`script_on_real_world`).
//!
//! **The swap model.** The current space's tabs are `BrowserState::strip`; the other spaces' are
//! parked (`BrowserState::parked`). Entering a space is `Event::SpaceEntered` (the strips trade
//! places: `BrowserState::apply`) with the work around it that only the engine does:
//!
//! - *Leaving.* The tab on screen is stamped (it has its quarter hour from now), and the pins of the
//!   space go to sleep at once, unless something keeps them awake (`lifecycle::sleep_on_leave`: audio,
//!   a call, unsent text, a keep-awake site, a floating video, a page's own dialog). The other tabs
//!   wait for the normal timer, which now walks the parked strips too (`tabs.tick`).
//! - *Arriving.* The remembered tab of the space is selected and woken (the only view a switch
//!   makes); with none, its first tab that is not a pin; with none of those, a blank tab opens
//!   (the last-tab rule: it has no view until its first address, as any blank tab), and the
//!   keyboard goes to the address field, as for any new blank tab.
//! - *The data store.* A view made here is on its space's store (`store_key_in`): the state the
//!   command reads is still the one before the switch, so the space is named, not looked up.
//!
//! - **`space.new {name?, icon?, accent?, sharesSignIns?}`** adds a space at the end, **enters it**, and
//!   answers `{space, selected, changed}`. The name is `Space N` (N is the number of spaces it makes)
//!   unless given (`clean_name`: trimmed, 1 to 40 characters, no control character), the icon is the first
//!   of the palette that no space has unless given (`valid_icon`: one emoji), the accent colour is the
//!   first of the eight that no space has unless given (`Spaces::next_accent`; 0 to 7), and it shares the
//!   profile's sign-ins unless told it does not. At most `MAX_SPACES` (`busy`).
//! - **`space.rename {space?, name, accent?}`**, **`space.setIcon {space?, icon}`**,
//!   **`space.setAccent {space?, accent}`**, **`space.move {space?, to}`**: `space` is the current one
//!   when left out. `to` is an index in the list (past the end is the end). `accent` is a whole number
//!   from 0 to 7 (`SPACE_ACCENT_NAMES`: Slate, Maroon, ...; 0 is the neutral look), and anything else is
//!   `BadParams` (`checked_accent`). `space.rename` takes the colour too (P6 C) so that the Rename card,
//!   whose button runs one command, sets the name and the colour together, and a colour that is none
//!   refuses the whole rename.
//! - **`space.delete {space?}`**: the first space cannot be (`unavailable`). When it is the current
//!   one, the first space is entered first. Its tabs close, and are not offered to `tab.reopen`; their
//!   views go. A space with sign-ins of its own has its data store erased (`Effect::EraseStore`, after
//!   the views are gone); one that shares the profile's sign-ins erases nothing, and the answer says
//!   which: `{closed, erased}`.
//! - **`space.enter {space}`**, **`space.enterIndex {index}`** (1 to 9, as ⌃1 to ⌃9; past the last space
//!   nothing happens), **`space.next`**, **`space.prev`** (wrapping round the list): answer
//!   `{space, selected, changed}`. `changed` is false when the space is the one the person is in.
//!   `selected` is the tab now shown, and none for a private tab to a script on a real world (R4).
//! - **`tab.moveToSpace {tab?, space}`**: the tab (the selected one when left out, and in the current
//!   space: a command acts on the tabs the person is looking at) goes to the end of that space's
//!   strip, a pin to the end of its pins, without switching. A private tab never moves (R4: it belongs
//!   to no space; `unavailable`), nor into the space it is in. When it was the selected tab, its
//!   neighbour is shown (and the window is never left with no tab: a blank one opens for the person).
//!   A tab that had a view on another data store than its new space's loses it (it comes back as a
//!   fresh page on the right store); a pin that lands in a space that is not shown sleeps. The answer
//!   is `{tab, space, name}`, for the window's notice, "Moved to <name>".

use emblem_domain::spaces::{SPACE_ACCENT_NAMES, clean_name, valid_icon};
use emblem_domain::tabs::lifecycle::{self, Transition};
use emblem_domain::{BrowserState, Event, Life, Space, Strip, Tab};
use emblem_primitives::{DisabledReason, ErrorCode, SpaceId, StoreKey, TabId};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::tab::{close_tab_events, open_tab};
use super::window::give_field_the_keyboard;
use super::{hidden_from_script, script_on_real_world, store_key_in, target, wake, wake_effect_in};
use crate::{
    Access, CmdError, Command, CommandSpec, Ctx, Effect, Example, Kind, Outcome, Surface, Surfaces,
    spec,
};

const UI_SCRIPT: Surfaces = Surfaces::UI.union(Surfaces::SCRIPT);

/// The most spaces a profile may have. A script could otherwise make them without end; ⌃1 to ⌃9 reach
/// the first nine, and the foot of the sidebar has room for a row of them.
pub(crate) const MAX_SPACES: usize = 32;

/// What every space command says while the flag is off.
const SPACES_OFF: DisabledReason = DisabledReason {
    code: ErrorCode::Unavailable,
    message: "spaces are off: turn on Spaces and profiles in Settings",
};

const NAME_RULE: &str = "name: 1 to 40 characters, no control characters";
const ICON_RULE: &str = "icon: one emoji";
const ACCENT_RULE: &str = "accent: a whole number from 0 to 7 (0 Slate, 1 Maroon, 2 Orange, 3 Olive, 4 Green, 5 Teal, 6 Blue, 7 Violet)";

/// The accent colour `raw` asks for, 0 to 7. A number is read as a wide integer so that one below 0 or
/// above 255 gets the rule in words and not a decoder's "expected u8".
fn checked_accent(raw: i64) -> Result<u8, CmdError> {
    u8::try_from(raw)
        .ok()
        .filter(|accent| usize::from(*accent) < SPACE_ACCENT_NAMES.len())
        .ok_or_else(|| CmdError::bad_params(ACCENT_RULE))
}

pub(super) fn all() -> Vec<CommandSpec> {
    vec![
        spec::<SpaceNew>(),
        spec::<SpaceRename>(),
        spec::<SpaceSetIcon>(),
        spec::<SpaceSetAccent>(),
        spec::<SpaceMove>(),
        spec::<SpaceDelete>(),
        spec::<SpaceEnter>(),
        spec::<SpaceEnterIndex>(),
        spec::<SpaceNext>(),
        spec::<SpacePrev>(),
        spec::<TabMoveToSpace>(),
    ]
}

/// `available` of every command here: only with the flag on.
fn spaces_on(s: &BrowserState) -> Result<(), DisabledReason> {
    if s.settings.flags.spaces {
        Ok(())
    } else {
        Err(SPACES_OFF)
    }
}

/// What the commands of this file that go to a space answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
pub(crate) struct Entered {
    /// The space the person is in now.
    pub space: SpaceId,
    /// The tab shown now; `null` when none, or when it is a private tab and the caller is a script
    /// on a real world.
    pub selected: Option<TabId>,
    /// False when the person was in that space already.
    pub changed: bool,
}

/// What `space.delete` answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
pub(crate) struct Deleted {
    /// How many tabs closed with the space.
    pub closed: usize,
    /// Whether its data store (cookies, sign-ins) was erased: only for a space with its own.
    pub erased: bool,
}

/// What `tab.moveToSpace` answers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
pub(crate) struct Moved {
    pub tab: TabId,
    pub space: SpaceId,
    /// The space's name, for the notice "Moved to <name>".
    pub name: String,
}

/// The space `id` names, or the current one.
fn named<'a>(ctx: &Ctx<'a>, id: Option<SpaceId>) -> Result<&'a Space, CmdError> {
    let spaces = &ctx.state().spaces;
    match id {
        Some(id) => spaces
            .get(id)
            .ok_or_else(|| CmdError::not_found(format!("no space {id}"))),
        None => Ok(spaces.current_space()),
    }
}

/// The tab the person is looking at, as the caller may know it: none for a private tab to a script on
/// a real world.
fn shown(ctx: &Ctx<'_>, tab: &Tab) -> Option<TabId> {
    (!hidden_from_script(ctx, tab)).then_some(tab.id)
}

/// The tab now selected in the current space, as the caller may know it.
fn shown_selected(ctx: &Ctx<'_>) -> Option<TabId> {
    ctx.state()
        .strip
        .selected_tab()
        .and_then(|tab| shown(ctx, tab))
}

/// Goes to `space`, which is not the current one: see the module docs ("Leaving", "Arriving").
/// `sleep_pins` is false when the space left is about to be deleted (its tabs close anyway). The
/// tab that is shown afterwards, as the caller may know it. `pick` says which tab of `space` is
/// shown (`Pick`).
fn arrive(ctx: &mut Ctx<'_>, space: &Space, sleep_pins: bool, pick: Pick) -> Option<TabId> {
    let st = ctx.state();
    let now = ctx.now();
    if sleep_pins {
        for t in lifecycle::sleep_on_leave(&st.strip, &st.settings) {
            // A pin that is on screen until now is asked first (`live_work`).
            // One an agent works in goes on, and sleeps by the normal timer after it.
            if let Transition::Sleep(id) = t
                && !ctx.agent_keeps_awake(id, st.pressure)
                && !st
                    .strip
                    .get(id)
                    .is_some_and(|tab| super::live_work::unasked(ctx, tab))
            {
                ctx.emit(Event::TabLife {
                    id,
                    life: Life::Sleeping,
                    surface: None,
                });
                ctx.effect(Effect::DestroyView {
                    tab: id,
                    snapshot: true,
                });
            }
        }
    }
    // The tab on screen is used until now: its time to sleep counts from here, as it does when
    // another tab of the same space is selected over it.
    if let Some(left) = st.strip.selected {
        ctx.emit(Event::TabSelected { id: left, at: now });
    }
    ctx.emit(Event::SpaceEntered { space: space.id });
    let strip = st.parked.get(&space.id);
    let chosen = strip.and_then(|s| match pick {
        Pick::Remembered => remembered(s),
        Pick::Tab(id) => s.get(id).or_else(|| remembered(s)),
        Pick::Blank => None,
    });
    match chosen {
        Some(tab) => {
            ctx.emit(Event::TabSelected {
                id: tab.id,
                at: now,
            });
            wake_in(ctx, tab, space);
            // Split view (#28): the pair it is a page of is on screen again, both pages.
            if let Some(strip) = strip {
                super::wake_partner(ctx, strip, tab.id, Some(space));
            }
            shown(ctx, tab)
        }
        None => Some(open_blank_in(ctx)),
    }
}

/// Wakes `tab` of `space` as `lifecycle::on_select` says: a record or a crashed page gets a view on
/// its space's store, a sleeping one is restored.
fn wake_in(ctx: &mut Ctx<'_>, tab: &Tab, space: &Space) {
    for t in lifecycle::on_select(None, tab) {
        if let Transition::Wake(id) = t
            && id == tab.id
            && let Some(effect) = wake_effect_in(ctx.state(), tab, space)
        {
            ctx.effect(effect);
        }
    }
}

/// A blank tab in `space`, shown: what a space with no tab to show gets when it is entered. It has
/// no web view (a blank tab is `Life::Record`; its first navigation makes the view, on the store of
/// the space it is in then: `tab::open_tab`). A script's is a bench tab (R4: nothing of it is kept).
/// The keyboard goes to the address field for the window.
fn open_blank_in(ctx: &mut Ctx<'_>) -> TabId {
    super::tab::open_blank(ctx)
}

/// What turning the `spaces` flag off does when the person is not in the first space (`settings.set`):
/// the first space is entered, as the launch with the flag off shows it (`session.restore`), so the
/// window is never left on a space that nothing can leave. The other spaces stay parked and are still
/// written back whole; turning the flag on again enters nothing (the person stays where they are).
pub(super) fn enter_first_space(ctx: &mut Ctx<'_>) {
    let st = ctx.state();
    if st.spaces.current() == SpaceId::FIRST {
        return;
    }
    if let Some(first) = st.spaces.get(SpaceId::FIRST) {
        arrive(ctx, first, true, Pick::Remembered);
    }
}

/// The tab a space shows when it is entered: its remembered one, else its first that is not a pin.
fn remembered(strip: &Strip) -> Option<&Tab> {
    strip
        .selected_tab()
        .or_else(|| strip.tabs.iter().find(|t| !t.pinned))
}

/// Which tab of the space entered is shown (`arrive`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Pick {
    /// Its remembered tab; with none, its first tab that is not a pin; with none, a blank tab.
    Remembered,
    /// This one (`Remembered` when the space has no such tab).
    Tab(TabId),
    /// A new blank tab: the space's last tab was just closed in this call.
    Blank,
}

/// Enters `space`, which is not the current one, showing `pick`: a tab the window shows aside while
/// the `spaces` flag is off (`BrowserState::agent_aside`), as a switch to it with the flag on would
/// (`tab.select`, `tab.close`). Nothing when `space` is the current one or no space.
pub(super) fn enter_at(ctx: &mut Ctx<'_>, space: SpaceId, pick: Pick) {
    if space == ctx.state().spaces.current() {
        return;
    }
    if let Some(space) = ctx.state().spaces.get(space) {
        arrive(ctx, space, true, pick);
    }
}

/// `space.enter` and the others that end in a space: nothing when it is the current one.
fn enter(ctx: &mut Ctx<'_>, space: &Space) -> Entered {
    if space.id == ctx.state().spaces.current() {
        return Entered {
            space: space.id,
            selected: shown_selected(ctx),
            changed: false,
        };
    }
    let selected = arrive(ctx, space, true, Pick::Remembered);
    Entered {
        space: space.id,
        selected,
        changed: true,
    }
}

// ---- space.new --------------------------------------------------------------------------------

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, default, rename_all = "camelCase")]
pub(crate) struct NewParams {
    /// What it is called; `Space N` when left out.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// One emoji; the first of the palette that no space has when left out.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// The accent colour, 0 to 7 (0 is the neutral look); the first colour no space has when left out.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub accent: Option<i64>,
    /// Does it use the profile's cookies and sign-ins? Yes when left out.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shares_sign_ins: Option<bool>,
}

/// `space.new {name?, icon?, accent?, sharesSignIns?}`: see the module docs.
pub(crate) struct SpaceNew;

impl Command for SpaceNew {
    const ID: &'static str = "space.new";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = UI_SCRIPT;
    type Params = NewParams;
    type Output = Entered;

    fn available(s: &BrowserState) -> Result<(), DisabledReason> {
        spaces_on(s)
    }

    fn examples() -> Vec<Example<NewParams>> {
        vec![
            Example::err(
                NewParams::default(),
                ErrorCode::Unavailable,
                "spaces are off (they are by default). With them on: a new space, named `Space N`, with the first free icon, that shares the profile's sign-ins, entered",
            ),
            Example::err(
                NewParams {
                    name: Some("Banking".to_owned()),
                    icon: Some("🏦".to_owned()),
                    accent: None,
                    shares_sign_ins: Some(false),
                },
                ErrorCode::Unavailable,
                "with spaces on, a space with sign-ins of its own, signed out of everything",
            ),
            Example::err(
                NewParams {
                    name: Some("Reading".to_owned()),
                    accent: Some(5),
                    ..NewParams::default()
                },
                ErrorCode::Unavailable,
                "with spaces on, a space tinted Teal (accent 5; 0 to 7, the first colour no space has when left out)",
            ),
        ]
    }

    fn run(ctx: &mut Ctx<'_>, p: NewParams) -> Result<Outcome<Entered>, CmdError> {
        let st = ctx.state();
        if st.spaces.list().len() >= MAX_SPACES {
            return Err(CmdError::new(
                ErrorCode::Busy,
                format!("at most {MAX_SPACES} spaces: delete one first"),
            ));
        }
        let name = match p.name {
            Some(name) => clean_name(&name).ok_or_else(|| CmdError::bad_params(NAME_RULE))?,
            None => format!("Space {}", st.spaces.list().len() + 1),
        };
        let icon = match p.icon {
            Some(icon) if valid_icon(&icon) => icon,
            Some(_) => return Err(CmdError::bad_params(ICON_RULE)),
            None => st.spaces.next_icon().to_owned(),
        };
        let accent = match p.accent {
            Some(raw) => checked_accent(raw)?,
            None => st.spaces.next_accent(),
        };
        let space = Space {
            id: st.spaces.next_space_id(),
            name,
            icon,
            shares_sign_ins: p.shares_sign_ins.unwrap_or(true),
            agent: false,
            accent,
            new_tab: None,
        };
        ctx.emit(Event::SpaceAdded {
            space: space.clone(),
        });
        let selected = arrive(ctx, &space, true, Pick::Remembered);
        Ok(Outcome::Ready(Entered {
            space: space.id,
            selected,
            changed: true,
        }))
    }
}

// ---- space.rename, space.setIcon, space.move ----------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RenameParams {
    /// The space; the current one when left out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space: Option<SpaceId>,
    /// 1 to 40 characters, no control character; white space around it is dropped.
    pub name: String,
    /// A new accent colour, 0 to 7, set with the name; the colour stays as it is when left out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accent: Option<i64>,
}

/// `space.rename {space?, name, accent?}`.
pub(crate) struct SpaceRename;

impl Command for SpaceRename {
    const ID: &'static str = "space.rename";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = UI_SCRIPT;
    type Params = RenameParams;
    type Output = ();

    fn available(s: &BrowserState) -> Result<(), DisabledReason> {
        spaces_on(s)
    }

    fn examples() -> Vec<Example<RenameParams>> {
        vec![Example::err(
            RenameParams {
                space: None,
                name: "Work".to_owned(),
                accent: None,
            },
            ErrorCode::Unavailable,
            "spaces are off (they are by default). With them on: the current space is called `Work`",
        )]
    }

    fn run(ctx: &mut Ctx<'_>, p: RenameParams) -> Result<Outcome<()>, CmdError> {
        let space = named(ctx, p.space)?;
        let name = clean_name(&p.name).ok_or_else(|| CmdError::bad_params(NAME_RULE))?;
        let accent = p.accent.map(checked_accent).transpose()?;
        if name != space.name {
            ctx.emit(Event::SpaceRenamed {
                space: space.id,
                name,
            });
        }
        if let Some(accent) = accent.filter(|accent| *accent != space.accent) {
            ctx.emit(Event::SpaceAccentSet {
                space: space.id,
                accent,
            });
        }
        Ok(Outcome::Ready(()))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SetIconParams {
    /// The space; the current one when left out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space: Option<SpaceId>,
    /// One emoji.
    pub icon: String,
}

/// `space.setIcon {space?, icon}`.
pub(crate) struct SpaceSetIcon;

impl Command for SpaceSetIcon {
    const ID: &'static str = "space.setIcon";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = UI_SCRIPT;
    type Params = SetIconParams;
    type Output = ();

    fn available(s: &BrowserState) -> Result<(), DisabledReason> {
        spaces_on(s)
    }

    fn examples() -> Vec<Example<SetIconParams>> {
        vec![Example::err(
            SetIconParams {
                space: Some(SpaceId::from_raw(2)),
                icon: "🚀".to_owned(),
            },
            ErrorCode::Unavailable,
            "spaces are off (they are by default). With them on: space 2 gets a rocket",
        )]
    }

    fn run(ctx: &mut Ctx<'_>, p: SetIconParams) -> Result<Outcome<()>, CmdError> {
        let space = named(ctx, p.space)?;
        if !valid_icon(&p.icon) {
            return Err(CmdError::bad_params(ICON_RULE));
        }
        if p.icon != space.icon {
            ctx.emit(Event::SpaceIconSet {
                space: space.id,
                icon: p.icon,
            });
        }
        Ok(Outcome::Ready(()))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SetAccentParams {
    /// The space; the current one when left out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space: Option<SpaceId>,
    /// The accent colour: a whole number from 0 to 7 (0 Slate, 1 Maroon, 2 Orange, 3 Olive, 4 Green,
    /// 5 Teal, 6 Blue, 7 Violet). 0 is the neutral look.
    pub accent: i64,
}

/// `space.setAccent {space?, accent}`: the colour the space tints its window with. It changes no tab,
/// does not switch space, and says nothing when the space has that colour already.
pub(crate) struct SpaceSetAccent;

impl Command for SpaceSetAccent {
    const ID: &'static str = "space.setAccent";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = UI_SCRIPT;
    type Params = SetAccentParams;
    type Output = ();

    fn available(s: &BrowserState) -> Result<(), DisabledReason> {
        spaces_on(s)
    }

    fn examples() -> Vec<Example<SetAccentParams>> {
        vec![Example::err(
            SetAccentParams {
                space: Some(SpaceId::from_raw(2)),
                accent: 1,
            },
            ErrorCode::Unavailable,
            "spaces are off (they are by default). With them on: space 2 is tinted Maroon (0 to 7)",
        )]
    }

    fn run(ctx: &mut Ctx<'_>, p: SetAccentParams) -> Result<Outcome<()>, CmdError> {
        let space = named(ctx, p.space)?;
        let accent = checked_accent(p.accent)?;
        if accent != space.accent {
            ctx.emit(Event::SpaceAccentSet {
                space: space.id,
                accent,
            });
        }
        Ok(Outcome::Ready(()))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct MoveParams {
    /// The space; the current one when left out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space: Option<SpaceId>,
    /// The index in the list it ends at (0 is the first place; past the end is the end).
    pub to: usize,
}

/// `space.move {space?, to}`.
pub(crate) struct SpaceMove;

impl Command for SpaceMove {
    const ID: &'static str = "space.move";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = UI_SCRIPT;
    type Params = MoveParams;
    type Output = ();

    fn available(s: &BrowserState) -> Result<(), DisabledReason> {
        spaces_on(s)
    }

    fn examples() -> Vec<Example<MoveParams>> {
        vec![Example::err(
            MoveParams {
                space: Some(SpaceId::from_raw(2)),
                to: 0,
            },
            ErrorCode::Unavailable,
            "spaces are off (they are by default). With them on: space 2 goes first",
        )]
    }

    fn run(ctx: &mut Ctx<'_>, p: MoveParams) -> Result<Outcome<()>, CmdError> {
        let spaces = &ctx.state().spaces;
        let space = named(ctx, p.space)?;
        let from = spaces.index_of(space.id);
        let to = p.to.min(spaces.list().len().saturating_sub(1));
        if from != Some(to) {
            ctx.emit(Event::SpaceMoved {
                space: space.id,
                to,
            });
        }
        Ok(Outcome::Ready(()))
    }
}

// ---- space.delete -----------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct MaybeSpace {
    /// The space; the current one when left out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space: Option<SpaceId>,
}

/// `space.delete {space?}`: see the module docs.
pub(crate) struct SpaceDelete;

impl Command for SpaceDelete {
    const ID: &'static str = "space.delete";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = UI_SCRIPT;
    type Params = MaybeSpace;
    type Output = Deleted;

    fn available(s: &BrowserState) -> Result<(), DisabledReason> {
        spaces_on(s)
    }

    fn examples() -> Vec<Example<MaybeSpace>> {
        vec![Example::err(
            MaybeSpace {
                space: Some(SpaceId::from_raw(2)),
            },
            ErrorCode::Unavailable,
            "spaces are off (they are by default). With them on: space 2 and its tabs are gone",
        )]
    }

    fn run(ctx: &mut Ctx<'_>, p: MaybeSpace) -> Result<Outcome<Deleted>, CmdError> {
        if script_on_real_world(ctx) {
            return Err(CmdError::new(
                ErrorCode::Unavailable,
                "deleting a space is not scriptable here",
            ));
        }
        let st = ctx.state();
        let space = named(ctx, p.space)?;
        if space.id == SpaceId::FIRST {
            return Err(CmdError::new(
                ErrorCode::Unavailable,
                "the first space cannot be deleted",
            ));
        }
        // Another window's person-chosen page is not closed from under it (#29).
        if st
            .windows
            .back()
            .values()
            .any(|window| window.space == Some(space.id))
        {
            return Err(CmdError::new(
                ErrorCode::Unavailable,
                "Another window is in this Space. Change its Space or close it first.",
            ));
        }
        let was_current = space.id == st.spaces.current();
        if was_current {
            // The first space is there, always (`Spaces`); it is entered first, so the person is
            // never left in a space that is gone. Its pins are not slept: the tabs of the space
            // that is left close in a moment.
            let first = st.spaces.get(SpaceId::FIRST).unwrap_or(space);
            arrive(ctx, first, false, Pick::Remembered);
        }
        let mut doomed: Vec<&Tab> = if was_current {
            st.strip.tabs.iter().collect()
        } else {
            st.parked
                .get(&space.id)
                .map(|strip: &Strip| strip.tabs.iter().collect())
                .unwrap_or_default()
        };
        // Its tabs in the other windows too: the space is shared, and it goes everywhere.
        doomed.extend(
            st.windows
                .back()
                .values()
                .filter_map(|window| window.parked.get(&space.id))
                .flat_map(|strip| &strip.tabs),
        );
        // Each tab closes as `tab.close` closes it (its dialogs answered, its views and kept pages
        // dropped), in the strip it is in. They go with the space's own reopen list, so
        // `tab.reopen` never offers them.
        for tab in &doomed {
            close_tab_events(ctx, tab);
        }
        ctx.emit(Event::SpaceRemoved { space: space.id });
        let erased = !space.shares_sign_ins;
        if erased {
            // After the views: WebKit refuses to erase a store a view still uses.
            ctx.effect(Effect::EraseStore {
                key: StoreKey::Space(st.profiles.current().clone(), space.id),
            });
        }
        Ok(Outcome::Ready(Deleted {
            closed: doomed.len(),
            erased,
        }))
    }
}

// ---- space.enter, space.enterIndex, space.next, space.prev ---------------------------------------

#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct EnterParams {
    pub space: SpaceId,
}

/// `space.enter {space}`.
pub(crate) struct SpaceEnter;

impl Command for SpaceEnter {
    const ID: &'static str = "space.enter";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = UI_SCRIPT;
    type Params = EnterParams;
    type Output = Entered;

    fn available(s: &BrowserState) -> Result<(), DisabledReason> {
        spaces_on(s)
    }

    fn examples() -> Vec<Example<EnterParams>> {
        vec![Example::err(
            EnterParams {
                space: SpaceId::from_raw(2),
            },
            ErrorCode::Unavailable,
            "spaces are off (they are by default). With them on: go to space 2",
        )]
    }

    fn run(ctx: &mut Ctx<'_>, p: EnterParams) -> Result<Outcome<Entered>, CmdError> {
        let space = named(ctx, Some(p.space))?;
        Ok(Outcome::Ready(enter(ctx, space)))
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct IndexParams {
    /// The digit on the key: 1 to 9 are the first nine spaces in the list.
    pub index: u8,
}

/// `space.enterIndex {index}`: ⌃1 to ⌃9.
pub(crate) struct SpaceEnterIndex;

impl Command for SpaceEnterIndex {
    const ID: &'static str = "space.enterIndex";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = UI_SCRIPT;
    type Params = IndexParams;
    type Output = Entered;

    fn available(s: &BrowserState) -> Result<(), DisabledReason> {
        spaces_on(s)
    }

    fn examples() -> Vec<Example<IndexParams>> {
        vec![Example::err(
            IndexParams { index: 2 },
            ErrorCode::Unavailable,
            "spaces are off (they are by default). With them on, ctrl-2: the second space",
        )]
    }

    fn run(ctx: &mut Ctx<'_>, p: IndexParams) -> Result<Outcome<Entered>, CmdError> {
        if !(1..=9).contains(&p.index) {
            return Err(CmdError::bad_params("index: 1 to 9"));
        }
        let st = ctx.state();
        // The digit on the key counts from 1; a space that is not there takes no action.
        let entered = match st.spaces.list().get(usize::from(p.index) - 1) {
            Some(space) => enter(ctx, space),
            None => Entered {
                space: st.spaces.current(),
                selected: shown_selected(ctx),
                changed: false,
            },
        };
        Ok(Outcome::Ready(entered))
    }
}

/// The space `step` away from the current one round the list, entered.
fn enter_step(ctx: &mut Ctx<'_>, next: bool) -> Entered {
    let spaces = &ctx.state().spaces;
    let id = if next {
        spaces.next_id()
    } else {
        spaces.prev_id()
    };
    match spaces.get(id) {
        Some(space) => enter(ctx, space),
        None => Entered {
            space: spaces.current(),
            selected: shown_selected(ctx),
            changed: false,
        },
    }
}

/// `space.next {}`: the space after the current one, wrapping round.
pub(crate) struct SpaceNext;

impl Command for SpaceNext {
    const ID: &'static str = "space.next";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = UI_SCRIPT;
    type Params = super::NoParams;
    type Output = Entered;

    fn available(s: &BrowserState) -> Result<(), DisabledReason> {
        spaces_on(s)
    }

    fn examples() -> Vec<Example<super::NoParams>> {
        vec![Example::err(
            super::NoParams {},
            ErrorCode::Unavailable,
            "spaces are off (they are by default). With them on: the next space",
        )]
    }

    fn run(ctx: &mut Ctx<'_>, _: super::NoParams) -> Result<Outcome<Entered>, CmdError> {
        Ok(Outcome::Ready(enter_step(ctx, true)))
    }
}

/// `space.prev {}`: the space before the current one, wrapping round.
pub(crate) struct SpacePrev;

impl Command for SpacePrev {
    const ID: &'static str = "space.prev";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = UI_SCRIPT;
    type Params = super::NoParams;
    type Output = Entered;

    fn available(s: &BrowserState) -> Result<(), DisabledReason> {
        spaces_on(s)
    }

    fn examples() -> Vec<Example<super::NoParams>> {
        vec![Example::err(
            super::NoParams {},
            ErrorCode::Unavailable,
            "spaces are off (they are by default). With them on: the space before",
        )]
    }

    fn run(ctx: &mut Ctx<'_>, _: super::NoParams) -> Result<Outcome<Entered>, CmdError> {
        Ok(Outcome::Ready(enter_step(ctx, false)))
    }
}

// ---- tab.moveToSpace --------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct MoveToSpaceParams {
    /// The tab; the selected one when left out. A tab of the current space.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tab: Option<TabId>,
    /// The space it goes to.
    pub space: SpaceId,
}

/// `tab.moveToSpace {tab?, space}`: see the module docs.
pub(crate) struct TabMoveToSpace;

impl Command for TabMoveToSpace {
    const ID: &'static str = "tab.moveToSpace";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = UI_SCRIPT;
    type Params = MoveToSpaceParams;
    type Output = Moved;

    fn available(s: &BrowserState) -> Result<(), DisabledReason> {
        spaces_on(s)
    }

    fn examples() -> Vec<Example<MoveToSpaceParams>> {
        vec![Example::err(
            MoveToSpaceParams {
                tab: None,
                space: SpaceId::from_raw(2),
            },
            ErrorCode::Unavailable,
            "spaces are off (they are by default). With them on: the selected tab goes to space 2, and the person stays here",
        )]
    }

    fn run(ctx: &mut Ctx<'_>, p: MoveToSpaceParams) -> Result<Outcome<Moved>, CmdError> {
        let st = ctx.state();
        let tab = target(ctx, p.tab)?;
        let dest = named(ctx, Some(p.space))?;
        if tab.private {
            return Err(CmdError::new(
                ErrorCode::Unavailable,
                "a private tab belongs to no space",
            ));
        }
        if dest.id == st.spaces.current() {
            return Err(CmdError::new(
                ErrorCode::Unavailable,
                "the tab is in that space already",
            ));
        }
        let from = st.spaces.current_space();
        let was_selected = st.strip.selected == Some(tab.id);
        // The neighbour that will be shown, worked out as the strip will (`Strip::take`).
        // Split view (#28): the other page of the pair on screen stays, and is selected.
        let partner = st.strip.on_screen(st.settings.flags.split_view).partner;
        let mut after = st.strip.clone();
        let next: Option<Tab> = if was_selected {
            after.take(tab.id);
            after.pairs_hold();
            partner
                .and_then(|p| after.get(p))
                .or_else(|| after.selected_tab())
                .cloned()
        } else {
            None
        };
        let has_page = tab.life.has_view() || tab.life == Life::Sleeping;
        if has_page && store_key_in(st, tab, from) != store_key_in(st, tab, dest) {
            // Its page lives on the data store of the space it leaves: it is made again on the
            // new one when it is woken.
            ctx.emit(Event::TabLife {
                id: tab.id,
                life: Life::dormant(tab.url.as_ref()),
                surface: None,
            });
            ctx.effect(Effect::DestroyView {
                tab: tab.id,
                snapshot: false,
            });
        } else if tab.pinned && tab.life.has_view() && !super::live_work::unasked(ctx, tab) {
            // A pin in a space that is not shown sleeps at once, as the pins of a space left do
            // (one that was on screen is asked first).
            let alone = Strip {
                tabs: vec![tab.clone()],
                ..Strip::default()
            };
            if !lifecycle::sleep_on_leave(&alone, &st.settings).is_empty()
                && !ctx.agent_keeps_awake(tab.id, st.pressure)
            {
                ctx.emit(Event::TabLife {
                    id: tab.id,
                    life: Life::Sleeping,
                    surface: None,
                });
                ctx.effect(Effect::DestroyView {
                    tab: tab.id,
                    snapshot: true,
                });
            }
        }
        ctx.emit(Event::TabMovedToSpace {
            tab: tab.id,
            space: dest.id,
        });
        if was_selected {
            match next {
                Some(next) => {
                    ctx.emit(Event::TabSelected {
                        id: next.id,
                        at: ctx.now(),
                    });
                    wake(ctx, None, &next);
                    super::wake_partner(ctx, &after, next.id, None);
                }
                // The window is never left with no tab, as when the last tab is closed; a script's
                // call leaves the strip as it is.
                None if ctx.surface() == Surface::Ui => {
                    open_tab(ctx, None, false, false)?;
                    give_field_the_keyboard(ctx);
                }
                None => {}
            }
        }
        Ok(Outcome::Ready(Moved {
            tab: tab.id,
            space: dest.id,
            name: dest.name.clone(),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use emblem_domain::spaces::MAX_NAME_CHARS;

    #[test]
    fn there_are_eleven_space_commands_and_the_limits_are_what_the_module_says() {
        assert_eq!(all().len(), 11);
        assert_eq!(MAX_NAME_CHARS, 40, "the rule the BadParams message states");
        assert!(NAME_RULE.contains("40"));
        assert_eq!(MAX_SPACES, 32);
    }
}
