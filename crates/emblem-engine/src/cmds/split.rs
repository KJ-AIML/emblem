//! Split view (#28): two pages side by side in one window, behind the `split_view` flag (R6).
//!
//! - **`split.open {tab?}`**: pairs the selected tab with `tab`, or, without `tab`, with a blank
//!   tab of the same kind opened right of it (after any pair), which it selects and gives the
//!   address field. With a pair already on screen it focuses the right page.
//! - **`split.focus {side}`**: `left`, `right` or `other`: selects that page of the pair on screen.
//! - **`split.swap`**: the two pages change sides (the split becomes `1000 - permille`).
//! - **`split.separate`**: the pair is two plain tabs again.
//! - **`split.closeBoth`**: closes both pages (two closed entries, two reopens).
//! - **`split.resize {permille}`**: the left page's share of the width, in thousandths, clamped to
//!   `PAIR_MIN ..= PAIR_MAX` (the divider sends one on release, 500 on a double-click).
//!
//! All are on `Surfaces::UI | SCRIPT` and answer `Unavailable` while the flag is off ("Turn on
//! Split view in Settings > Tabs."). Without a pair on screen: `Unavailable` "No split view on
//! screen."; a pin, an internal page or a reader: `Unavailable` "This tab can't be split."
//!
//! **Task 0 skeleton:** the specs, params and policy are final; every body answers `Unavailable`
//! "not built yet". Stream A writes the bodies (plan `2026-12-11-emblem-split-view-plan.md`).

use emblem_domain::BrowserState;
use emblem_primitives::{DisabledReason, ErrorCode, TabId};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::NoParams;
use crate::{Access, CmdError, Command, CommandSpec, Ctx, Example, Kind, Outcome, Surfaces, spec};

const UI_SCRIPT: Surfaces = Surfaces::UI.union(Surfaces::SCRIPT);

/// What every split command says while the flag is off.
pub(crate) const SPLIT_OFF: DisabledReason = DisabledReason {
    code: ErrorCode::Unavailable,
    message: "Turn on Split view in Settings > Tabs.",
};

/// What a split command says when no pair is on screen.
pub const NO_SPLIT_MESSAGE: &str = "No split view on screen.";

/// What `split.open` says of a pin, an internal page or a reader.
pub const CANT_SPLIT_MESSAGE: &str = "This tab can't be split.";

/// What every body says in the Task 0 skeleton.
const NOT_BUILT: &str = "split view is not built yet";

pub(super) fn all() -> Vec<CommandSpec> {
    vec![
        spec::<SplitOpen>(),
        spec::<SplitFocus>(),
        spec::<SplitSwap>(),
        spec::<SplitSeparate>(),
        spec::<SplitCloseBoth>(),
        spec::<SplitResize>(),
    ]
}

/// `available` of every command here: only with the flag on.
fn split_on(s: &BrowserState) -> Result<(), DisabledReason> {
    if s.settings.flags.split_view {
        Ok(())
    } else {
        Err(SPLIT_OFF)
    }
}

/// The Task 0 answer of every body.
fn not_built<T>() -> Result<Outcome<T>, CmdError> {
    Err(CmdError::new(ErrorCode::Unavailable, NOT_BUILT))
}

/// What the split commands answer: the pair on screen after the command.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
pub struct SplitShown {
    pub left: TabId,
    pub right: TabId,
    /// The left page's share of the width, in thousandths.
    pub permille: u16,
    /// The page that has the toolbar and the keyboard (the selected tab).
    pub focused: TabId,
}

/// `{ tab? }`: the tab to pair with the selected one; a new blank one when left out.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct OpenParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tab: Option<TabId>,
}

/// `split.open {tab?}`: see the module docs.
pub(crate) struct SplitOpen;

impl Command for SplitOpen {
    const ID: &'static str = "split.open";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = UI_SCRIPT;
    type Params = OpenParams;
    type Output = SplitShown;

    fn available(s: &BrowserState) -> Result<(), DisabledReason> {
        split_on(s)
    }

    fn examples() -> Vec<Example<OpenParams>> {
        vec![
            Example::err(
                OpenParams::default(),
                ErrorCode::Unavailable,
                "split view is off (it is by default). With it on: a blank tab of the same kind right of the selected one, paired with it, selected, the address field focused (⌥⌘N; Ctrl+Alt+N on a PC)",
            ),
            Example::err(
                OpenParams {
                    tab: Some(TabId(2)),
                },
                ErrorCode::Unavailable,
                "with split view on, the selected tab and tab 2 side by side",
            ),
        ]
    }

    fn run(_ctx: &mut Ctx<'_>, _p: OpenParams) -> Result<Outcome<SplitShown>, CmdError> {
        not_built()
    }
}

/// Which page of the pair `split.focus` selects.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Side {
    Left,
    Right,
    /// The page that is not focused now.
    Other,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct FocusParams {
    pub side: Side,
}

/// `split.focus {side}`: see the module docs.
pub(crate) struct SplitFocus;

impl Command for SplitFocus {
    const ID: &'static str = "split.focus";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = UI_SCRIPT;
    type Params = FocusParams;
    type Output = SplitShown;

    fn available(s: &BrowserState) -> Result<(), DisabledReason> {
        split_on(s)
    }

    fn examples() -> Vec<Example<FocusParams>> {
        vec![
            Example::err(
                FocusParams { side: Side::Left },
                ErrorCode::Unavailable,
                "split view is off. With it on and a pair on screen: the left page is selected (⌃←; no key on a PC)",
            ),
            Example::err(
                FocusParams { side: Side::Right },
                ErrorCode::Unavailable,
                "with split view on: the right page (⌃→; no key on a PC)",
            ),
            Example::err(
                FocusParams { side: Side::Other },
                ErrorCode::Unavailable,
                "with split view on: the page that is not focused",
            ),
        ]
    }

    fn run(_ctx: &mut Ctx<'_>, _p: FocusParams) -> Result<Outcome<SplitShown>, CmdError> {
        not_built()
    }
}

/// `split.swap`: see the module docs.
pub(crate) struct SplitSwap;

impl Command for SplitSwap {
    const ID: &'static str = "split.swap";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = UI_SCRIPT;
    type Params = NoParams;
    type Output = SplitShown;

    fn available(s: &BrowserState) -> Result<(), DisabledReason> {
        split_on(s)
    }

    fn examples() -> Vec<Example<NoParams>> {
        vec![Example::err(
            NoParams {},
            ErrorCode::Unavailable,
            "split view is off. With it on and a pair on screen: the two pages change sides",
        )]
    }

    fn run(_ctx: &mut Ctx<'_>, _p: NoParams) -> Result<Outcome<SplitShown>, CmdError> {
        not_built()
    }
}

/// `split.separate`: see the module docs.
pub(crate) struct SplitSeparate;

impl Command for SplitSeparate {
    const ID: &'static str = "split.separate";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = UI_SCRIPT;
    type Params = NoParams;
    type Output = ();

    fn available(s: &BrowserState) -> Result<(), DisabledReason> {
        split_on(s)
    }

    fn examples() -> Vec<Example<NoParams>> {
        vec![Example::err(
            NoParams {},
            ErrorCode::Unavailable,
            "split view is off. With it on and a pair on screen: two plain tabs again, the focused one stays selected",
        )]
    }

    fn run(_ctx: &mut Ctx<'_>, _p: NoParams) -> Result<Outcome<()>, CmdError> {
        not_built()
    }
}

/// `split.closeBoth`: see the module docs.
pub(crate) struct SplitCloseBoth;

impl Command for SplitCloseBoth {
    const ID: &'static str = "split.closeBoth";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = UI_SCRIPT;
    type Params = NoParams;
    type Output = ();

    fn available(s: &BrowserState) -> Result<(), DisabledReason> {
        split_on(s)
    }

    fn examples() -> Vec<Example<NoParams>> {
        vec![Example::err(
            NoParams {},
            ErrorCode::Unavailable,
            "split view is off. With it on and a pair on screen: both pages close (two reopens bring them back)",
        )]
    }

    fn run(_ctx: &mut Ctx<'_>, _p: NoParams) -> Result<Outcome<()>, CmdError> {
        not_built()
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ResizeParams {
    /// The left page's share of the width, in thousandths (clamped to 200 ..= 800).
    pub permille: u16,
}

/// `split.resize {permille}`: see the module docs.
pub(crate) struct SplitResize;

impl Command for SplitResize {
    const ID: &'static str = "split.resize";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = UI_SCRIPT;
    type Params = ResizeParams;
    type Output = SplitShown;

    fn available(s: &BrowserState) -> Result<(), DisabledReason> {
        split_on(s)
    }

    fn examples() -> Vec<Example<ResizeParams>> {
        vec![
            Example::err(
                ResizeParams { permille: 300 },
                ErrorCode::Unavailable,
                "split view is off. With it on and a pair on screen: the left page takes 30 % of the width",
            ),
            Example::err(
                ResizeParams { permille: 500 },
                ErrorCode::Unavailable,
                "with split view on: an even split (the divider's double-click)",
            ),
        ]
    }

    fn run(_ctx: &mut Ctx<'_>, _p: ResizeParams) -> Result<Outcome<SplitShown>, CmdError> {
        not_built()
    }
}
