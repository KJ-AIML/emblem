//! Split view (#28): two pages side by side in one window, behind the `split_view` flag (R6).
//!
//! - **`split.open {tab?}`**: pairs the selected tab with `tab`, or, without `tab`, with a blank
//!   tab of the same kind opened right of it (after any pair), which it selects and gives the
//!   address field. With a pair already on screen it focuses the right page.
//! - **`split.join {tab, with, side}`**: pairs `tab` with `with` on `side` (`"left"` or `"right"`),
//!   leaving any existing pair first; the two end up adjacent and paired with `tab` selected and on
//!   screen (sidebar drag-onto-row).
//! - **`split.focus {side}`**: `left`, `right` or `other`: selects that page of the pair on screen.
//! - **`split.swap {tab?}`**: the two pages change sides (the split becomes `1000 - permille`), on
//!   screen or named by one of its pages.
//! - **`split.rotate`**: flips the pair on screen between side-by-side (`columns`) and stacked
//!   (`rows`), keeping the pages and share.
//! - **`split.separate {tab?}`**: the pair is two plain tabs again, on screen or named by one of
//!   its pages.
//! - **`split.closeBoth`**: closes both pages (two closed entries, two reopens).
//! - **`split.resize {permille}`**: the left page's share of the width, in thousandths, clamped to
//!   `PAIR_MIN ..= PAIR_MAX` (the divider sends one on release, 500 on a double-click).
//!
//! All are on `Surfaces::UI | SCRIPT` and answer `Unavailable` while the flag is off ("Turn on
//! Split view in Settings > Tabs."). Without a pair on screen: `Unavailable` "No split view on
//! screen."; a pin, an internal page or a reader: `Unavailable` "This tab can't be split."
//!
//! The pair lives in the strip on screen (`Strip::splits`, plan decisions 2 and 3); its focused
//! page is the selected tab. Every command acts on the pair on screen (`BrowserState::shown_pair`),
//! so none of them names a window (#29). The state keeps both pages `Active` while they are on
//! screen (`BrowserState::settle_on_screen`); a command here wakes a page that has no view, as a
//! selection does (`wake_partner`). Plan `2026-12-11-emblem-split-view-plan.md`, decision 5.

use emblem_domain::tabs::{PAIR_EVEN, SplitAxis, TabPair};
use emblem_domain::{BrowserState, Event, Tab, TabOrigin};
use emblem_primitives::{DisabledReason, ErrorCode, TabId};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::tab::{close_tab_events, open_tab, script_tab_room};
use super::window::give_field_the_keyboard;
use super::{NoParams, select_and_wake, target, wake, wake_partner, wake_partner_anyway};
use crate::{
    Access, CmdError, Command, CommandSpec, Ctx, Example, Kind, Outcome, Surface, Surfaces, spec,
};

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

pub(super) fn all() -> Vec<CommandSpec> {
    vec![
        spec::<SplitOpen>(),
        spec::<SplitJoin>(),
        spec::<SplitFocus>(),
        spec::<SplitSwap>(),
        spec::<SplitRotate>(),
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

fn no_split() -> CmdError {
    CmdError::new(ErrorCode::Unavailable, NO_SPLIT_MESSAGE)
}

fn cant_split() -> CmdError {
    CmdError::new(ErrorCode::Unavailable, CANT_SPLIT_MESSAGE)
}

/// The pair on screen and its focused page (the selected tab); `Unavailable` "No split view on
/// screen." without one. For a script on a real world a private pair is none (R4, `target`).
fn shown<'a>(ctx: &Ctx<'a>) -> Result<(TabPair, &'a Tab), CmdError> {
    let focused = target(ctx, None).map_err(|_| no_split())?;
    let pair = ctx.state().shown_pair().copied().ok_or_else(no_split)?;
    Ok((pair, focused))
}

/// The flag turned on (`settings.set`) with the selected tab in a pair: the partner is on screen
/// again and wakes. The state the command reads has the flag off still.
pub(super) fn wake_partner_on_flag(ctx: &mut Ctx<'_>) {
    for view in ctx.state().window_views() {
        if let Some(selected) = view.strip.selected {
            wake_partner_anyway(ctx, view.strip, selected, None);
        }
    }
}

fn is_columns(axis: &SplitAxis) -> bool {
    *axis == SplitAxis::Columns
}

/// What the split commands answer: the pair on screen after the command. `window.probe` shows it
/// as `split`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
pub struct SplitShown {
    pub left: TabId,
    pub right: TabId,
    /// The left (or top) page's share of the shared axis, in thousandths.
    pub permille: u16,
    /// The page that has the toolbar and the keyboard (the selected tab).
    pub focused: TabId,
    /// The split axis (`columns` or `rows`). Omitted when `columns` so existing wire shapes stay
    /// unchanged.
    #[serde(default, skip_serializing_if = "is_columns")]
    pub axis: SplitAxis,
}

impl SplitShown {
    /// `pair` with `focused` the page that has the keyboard.
    pub fn of(pair: &TabPair, focused: TabId) -> SplitShown {
        SplitShown {
            left: pair.left,
            right: pair.right,
            permille: pair.permille,
            focused,
            axis: pair.axis,
        }
    }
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

    fn run(ctx: &mut Ctx<'_>, p: OpenParams) -> Result<Outcome<SplitShown>, CmdError> {
        let st = ctx.state();
        let selected = target(ctx, None)?;
        // A pair on screen already: its right page takes the focus.
        if let Some(pair) = st.shown_pair().copied() {
            if selected.id != pair.right
                && let Some(right) = st.strip.get(pair.right)
            {
                select_and_wake(ctx, right);
            }
            return Ok(Outcome::Ready(SplitShown::of(&pair, pair.right)));
        }
        if !st.strip.can_split(selected.id) {
            return Err(cant_split());
        }
        let right = match p.tab {
            None => open_blank_beside(ctx, selected)?,
            Some(id) => pair_with(ctx, selected, id)?,
        };
        Ok(Outcome::Ready(SplitShown {
            left: selected.id,
            right,
            permille: PAIR_EVEN,
            focused: right,
            axis: SplitAxis::Columns,
        }))
    }
}

/// Which side of the new pair `tab` takes in `split.join`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub(crate) enum JoinSide {
    Left,
    Right,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct JoinParams {
    /// The tab being placed into the pair (selected and on screen afterwards).
    pub tab: TabId,
    /// The tab it pairs with.
    pub with: TabId,
    /// Which side of the pair `tab` takes: `"left"` or `"right"`.
    pub side: JoinSide,
}

/// `split.join {tab, with, side}`: see the module docs.
pub(crate) struct SplitJoin;

impl Command for SplitJoin {
    const ID: &'static str = "split.join";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = UI_SCRIPT;
    type Params = JoinParams;
    type Output = SplitShown;

    fn available(s: &BrowserState) -> Result<(), DisabledReason> {
        split_on(s)
    }

    fn examples() -> Vec<Example<JoinParams>> {
        vec![
            Example::err(
                JoinParams {
                    tab: TabId(1),
                    with: TabId(2),
                    side: JoinSide::Right,
                },
                ErrorCode::Unavailable,
                "split view is off. With it on: tab 1 moves right of tab 2, pairs with it, and is selected",
            ),
            Example::err(
                JoinParams {
                    tab: TabId(2),
                    with: TabId(1),
                    side: JoinSide::Left,
                },
                ErrorCode::Unavailable,
                "with split view on: tab 2 moves left of tab 1, pairs with it, and is selected",
            ),
        ]
    }

    fn run(ctx: &mut Ctx<'_>, p: JoinParams) -> Result<Outcome<SplitShown>, CmdError> {
        let strip = &ctx.state().strip;
        let tab = target(ctx, Some(p.tab))?;
        let with = target(ctx, Some(p.with))?;
        if tab.id == with.id
            || !strip.can_split(tab.id)
            || !strip.can_split(with.id)
            || tab.private != with.private
        {
            return Err(cant_split());
        }
        let tab_pair = strip.pair_of(tab.id).copied();
        let with_pair = strip.pair_of(with.id).copied();
        if tab_pair.is_some() {
            ctx.emit(Event::SplitSeparated { tab: tab.id });
        }
        if with_pair.is_some() && with_pair != tab_pair {
            ctx.emit(Event::SplitSeparated { tab: with.id });
        }
        let (Some(at), Some(from)) = (strip.position(with.id), strip.position(tab.id)) else {
            return Err(cant_split());
        };
        // `TabMoved`'s `to` is the post-removal index where `tab` ends: right beside `with` on the
        // requested side.
        let to = match p.side {
            JoinSide::Left => {
                if from > at {
                    at
                } else {
                    at.saturating_sub(1)
                }
            }
            JoinSide::Right => {
                if from > at {
                    at + 1
                } else {
                    at
                }
            }
        };
        if from != to {
            ctx.emit(Event::TabMoved { id: tab.id, to });
        }
        let (left, right) = match p.side {
            JoinSide::Left => (tab.id, with.id),
            JoinSide::Right => (with.id, tab.id),
        };
        ctx.emit(Event::SplitMade { left, right });
        ctx.emit(Event::TabSelected {
            id: tab.id,
            at: ctx.now(),
        });
        let prev = strip.selected_tab();
        wake(ctx, prev, tab);
        wake(ctx, prev, with);
        Ok(Outcome::Ready(SplitShown::of(
            &TabPair::new(left, right, PAIR_EVEN),
            tab.id,
        )))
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

    fn run(ctx: &mut Ctx<'_>, p: FocusParams) -> Result<Outcome<SplitShown>, CmdError> {
        let (pair, focused) = shown(ctx)?;
        let to = match p.side {
            Side::Left => pair.left,
            Side::Right => pair.right,
            Side::Other => pair.partner(focused.id).ok_or_else(no_split)?,
        };
        if to != focused.id {
            let tab = ctx.state().strip.get(to).ok_or_else(no_split)?;
            // Both pages are on screen already: only a page without a view (a crashed one) wakes.
            select_and_wake(ctx, tab);
        }
        Ok(Outcome::Ready(SplitShown::of(&pair, to)))
    }
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SwapParams {
    /// A page of the pair to swap (the sidebar's pair row names its own pair, on screen or not).
    /// Without it, the pair on screen.
    #[serde(default)]
    pub tab: Option<TabId>,
}

/// `split.swap {tab?}`: see the module docs.
pub(crate) struct SplitSwap;

impl Command for SplitSwap {
    const ID: &'static str = "split.swap";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = UI_SCRIPT;
    type Params = SwapParams;
    type Output = SplitShown;

    fn available(s: &BrowserState) -> Result<(), DisabledReason> {
        split_on(s)
    }

    fn examples() -> Vec<Example<SwapParams>> {
        vec![
            Example::err(
                SwapParams::default(),
                ErrorCode::Unavailable,
                "split view is off. With it on and a pair on screen: the two pages change sides",
            ),
            Example::err(
                SwapParams {
                    tab: Some(TabId(3)),
                },
                ErrorCode::Unavailable,
                "split view is off. With it on: the pair tab 3 is in swaps sides, on screen or not",
            ),
        ]
    }

    fn run(ctx: &mut Ctx<'_>, p: SwapParams) -> Result<Outcome<SplitShown>, CmdError> {
        let (pair, focused) = match p.tab {
            // A pair of this strip, on screen or not (the sidebar's row); R4 through `target`.
            Some(id) => {
                let page = target(ctx, Some(id)).map_err(|_| no_split())?;
                let pair = ctx
                    .state()
                    .strip
                    .pair_of(page.id)
                    .copied()
                    .ok_or_else(no_split)?;
                let focused = ctx
                    .state()
                    .strip
                    .selected
                    .filter(|s| pair.contains(*s))
                    .unwrap_or(page.id);
                (pair, focused)
            }
            None => {
                let (pair, focused) = shown(ctx)?;
                (pair, focused.id)
            }
        };
        ctx.emit(Event::SplitSwapped { tab: focused });
        let swapped = TabPair::with_axis(
            pair.right,
            pair.left,
            PAIR_EVEN * 2 - pair.permille,
            pair.axis,
        );
        Ok(Outcome::Ready(SplitShown::of(&swapped, focused)))
    }
}

/// `split.rotate`: see the module docs.
pub(crate) struct SplitRotate;

impl Command for SplitRotate {
    const ID: &'static str = "split.rotate";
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
            "split view is off. With it on and a pair on screen: flips between side-by-side (columns) and stacked (rows)",
        )]
    }

    fn run(ctx: &mut Ctx<'_>, _p: NoParams) -> Result<Outcome<SplitShown>, CmdError> {
        let (pair, focused) = shown(ctx)?;
        ctx.emit(Event::SplitRotated { tab: focused.id });
        let rotated = TabPair::with_axis(pair.left, pair.right, pair.permille, pair.axis.rotated());
        Ok(Outcome::Ready(SplitShown::of(&rotated, focused.id)))
    }
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SeparateParams {
    /// A page of the pair to take apart (the sidebar's pair row names its own pair, on screen or
    /// not). Without it, the pair on screen.
    #[serde(default)]
    pub tab: Option<TabId>,
}

/// `split.separate {tab?}`: see the module docs.
pub(crate) struct SplitSeparate;

impl Command for SplitSeparate {
    const ID: &'static str = "split.separate";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = UI_SCRIPT;
    type Params = SeparateParams;
    type Output = ();

    fn available(s: &BrowserState) -> Result<(), DisabledReason> {
        split_on(s)
    }

    fn examples() -> Vec<Example<SeparateParams>> {
        vec![
            Example::err(
                SeparateParams::default(),
                ErrorCode::Unavailable,
                "split view is off. With it on and a pair on screen: two plain tabs again, the focused one stays selected",
            ),
            Example::err(
                SeparateParams {
                    tab: Some(TabId(3)),
                },
                ErrorCode::Unavailable,
                "split view is off. With it on: the pair tab 3 is in becomes two plain tabs, on screen or not",
            ),
        ]
    }

    fn run(ctx: &mut Ctx<'_>, p: SeparateParams) -> Result<Outcome<()>, CmdError> {
        let tab = match p.tab {
            // A pair of this strip, on screen or not (the sidebar's row); R4 through `target`.
            Some(id) => {
                let page = target(ctx, Some(id)).map_err(|_| no_split())?;
                if ctx.state().strip.pair_of(page.id).is_none() {
                    return Err(no_split());
                }
                page.id
            }
            None => shown(ctx)?.1.id,
        };
        // The selection does not move; the state steps a page that left the screen back to
        // `Background`.
        ctx.emit(Event::SplitSeparated { tab });
        Ok(Outcome::Ready(()))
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

    fn run(ctx: &mut Ctx<'_>, _p: NoParams) -> Result<Outcome<()>, CmdError> {
        let (pair, focused) = shown(ctx)?;
        let strip = &ctx.state().strip;
        let partner = pair
            .partner(focused.id)
            .and_then(|id| strip.get(id))
            .ok_or_else(no_split)?;
        // The window is never left with no tab (as `tab.close` of the last one).
        let last_of_the_window = ctx.surface() == Surface::Ui && strip.tabs.len() == 2;
        // The partner first, then the focused page: each goes to the reopen list where it was, so
        // two reopens bring them back side by side (as two plain tabs).
        close_tab_events(ctx, partner);
        close_tab_events(ctx, focused);
        // The strip picks the neighbour when the events are applied; work it out the same way.
        let mut after = strip.clone();
        after.close(partner.id);
        after.close(focused.id);
        after.pairs_hold();
        if let Some(next) = after.selected_tab() {
            ctx.emit(Event::TabSelected {
                id: next.id,
                at: ctx.now(),
            });
            wake(ctx, None, next);
            wake_partner(ctx, &after, next.id, None);
        } else if last_of_the_window {
            open_tab(ctx, None, false, false)?;
            give_field_the_keyboard(ctx);
        }
        Ok(Outcome::Ready(()))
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

    fn run(ctx: &mut Ctx<'_>, p: ResizeParams) -> Result<Outcome<SplitShown>, CmdError> {
        let (pair, focused) = shown(ctx)?;
        ctx.emit(Event::SplitResized {
            tab: focused.id,
            permille: p.permille,
        });
        let resized = TabPair::with_axis(pair.left, pair.right, p.permille, pair.axis);
        Ok(Outcome::Ready(SplitShown::of(&resized, focused.id)))
    }
}

/// `split.open {}`: a blank tab of the same kind as `selected` (private or not), opened right of it,
/// paired with it, selected, and the address field given the keyboard. No web view: a blank tab
/// gets one with its first address (P6). A script's is a bench tab (R4), within the script's cap.
/// Answers the new tab.
fn open_blank_beside(ctx: &mut Ctx<'_>, selected: &Tab) -> Result<TabId, CmdError> {
    let bench = ctx.surface() == Surface::Script;
    if bench {
        script_tab_room(ctx)?;
    }
    let id = ctx.next_tab_id();
    let mut tab = Tab::new(id, ctx.now());
    tab.private = selected.private;
    if bench {
        tab.origin = TabOrigin::Bench;
    }
    // `TabOpened` puts it right after the selected tab, which is in no pair.
    ctx.emit(Event::TabOpened(tab));
    ctx.emit(Event::SplitMade {
        left: selected.id,
        right: id,
    });
    ctx.emit(Event::TabSelected { id, at: ctx.now() });
    give_field_the_keyboard(ctx);
    Ok(id)
}

/// `split.open {tab}`: `tab` is put right of `selected` (out of any pair it was in), paired with
/// it, selected and woken. Refused for the selected tab itself, a tab that may not be split, or a
/// tab of the other kind (private next to normal). Answers `tab`.
fn pair_with(ctx: &mut Ctx<'_>, selected: &Tab, id: TabId) -> Result<TabId, CmdError> {
    let strip = &ctx.state().strip;
    let other = target(ctx, Some(id))?;
    if other.id == selected.id || !strip.can_split(other.id) || other.private != selected.private {
        return Err(cant_split());
    }
    if strip.pair_of(other.id).is_some() {
        ctx.emit(Event::SplitSeparated { tab: other.id });
    }
    let (Some(at), Some(from)) = (strip.position(selected.id), strip.position(other.id)) else {
        return Err(cant_split());
    };
    // `TabMoved`'s `to` is where the tab ends: right after the selected tab.
    let to = if from > at { at + 1 } else { at };
    if from != to {
        ctx.emit(Event::TabMoved { id: other.id, to });
    }
    ctx.emit(Event::SplitMade {
        left: selected.id,
        right: other.id,
    });
    ctx.emit(Event::TabSelected {
        id: other.id,
        at: ctx.now(),
    });
    // The selected tab is on screen already; `tab` wakes as a selected tab does. (Not its old
    // partner: that pair is gone.)
    wake(ctx, Some(selected), other);
    Ok(other.id)
}
