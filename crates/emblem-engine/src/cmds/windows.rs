//! Several browser windows (#29): `window.new`, `window.focus`, `window.close`, `window.reopen`,
//! `window.list`, `window.setFrame` and `tab.moveToWindow`. (`window.rs` has the older `window.*`
//! commands, about what one window shows.)
//!
//! **The model** is `emblem_domain::windows`: the state's own fields are the front window's, so every
//! other command keeps meaning "this window". A command that names a tab of another window, and what
//! a page of another window reports, run for that window without bringing it to the front: the engine
//! sees to it (`Engine::run_command`), not each command.
//!
//! **The app's part.** The state says which windows there are; the app makes them real on
//! `Effect::OpenWindow`, `CloseWindow` and `FocusWindow`, and says what the person did with
//! `window.focus` (a window became the active one), `window.close` (its red button) and
//! `window.setFrame`. Closing the LAST window is not a command: the app quits, as it always did, and
//! `window.close` answers `LAST_WINDOW`.
//!
//! - With the `several_windows` flag off (R6), or in an app that cannot show more than one
//!   (`Windows::host`), `window.new`, `window.reopen` and `tab.moveToWindow` are `Unavailable`. The
//!   others work: with one window there is nothing for them to do.
//! - A new window shows the space of the window it came from, with a blank tab, and the keyboard in
//!   its address field. A window has pins, a sidebar fold and a reopen list of its own.
//! - **`window.close {id?}`** closes every tab of it, in all its spaces, as `tab.close` would. What a
//!   session would keep of it (never a private tab, R4) can come back with `window.reopen`, this run.
//! - **`tab.moveToWindow {tab?, window?, to?, pair?}`** takes the tab with its live page: nothing
//!   reloads. The window its last tab leaves closes, unless it has tabs in another space.

use emblem_domain::browser_windows::{MAX_WINDOWS, WindowFrame};
use emblem_domain::tabs::SplitAxis;
use emblem_domain::{BrowserState, Event, SessionWindow, Strip, Tab, TabOrigin};
use emblem_primitives::{DisabledReason, ErrorCode, SpaceId, TabId, WindowId};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::session::fill_window;
use super::tab::{close_tab_events, open_blank};
use super::{NoParams, hidden_from_script, script_on_real_world, target, wake, wake_partner};
use crate::{
    Access, CmdError, Command, CommandSpec, Ctx, Effect, Example, Kind, Outcome, Surface, Surfaces,
    spec,
};

pub(super) fn all() -> Vec<CommandSpec> {
    vec![
        spec::<WindowNew>(),
        spec::<WindowFocus>(),
        spec::<WindowClose>(),
        spec::<WindowReopen>(),
        spec::<WindowList>(),
        spec::<WindowSetFrame>(),
        spec::<TabMoveToWindow>(),
    ]
}

/// What `window.close` answers for the only window there is: the app quits instead.
pub const LAST_WINDOW: &str = "This is the last window.";

/// What `tab.moveToWindow` answers when there is nothing to gain by it, or no way: a window of its own
/// for a window's only tab, or for the pair that is all it has, and a window that shows another space.
pub const ONLY_TAB: &str = "This is the window's only tab.";
pub const ONLY_TABS: &str = "These are the window's only tabs.";
pub const OTHER_SPACE: &str = "That window is in another Space.";

/// What a command that would leave another window with nothing true to show answers (a profile switch,
/// Spaces or Several windows turned off).
pub const CLOSE_OTHER_WINDOWS_FIRST: &str = "Close the other windows first.";

const UI_SCRIPT: Surfaces = Surfaces::UI.union(Surfaces::SCRIPT);

fn windows_on(s: &BrowserState) -> Result<(), DisabledReason> {
    let off = |message| {
        Err(DisabledReason {
            code: ErrorCode::Unavailable,
            message,
        })
    };
    if !s.settings.flags.several_windows {
        off("several windows are off")
    } else if !s.windows.host {
        off("Emblem shows one window here")
    } else {
        Ok(())
    }
}

fn unavailable(why: impl Into<String>) -> CmdError {
    CmdError::new(ErrorCode::Unavailable, why)
}

/// `CLOSE_OTHER_WINDOWS_FIRST` while more than one window is open.
pub(super) fn refuse_several(s: &BrowserState) -> Result<(), CmdError> {
    if s.windows.several() {
        Err(unavailable(CLOSE_OTHER_WINDOWS_FIRST))
    } else {
        Ok(())
    }
}

fn room_for_one(s: &BrowserState) -> Result<(), CmdError> {
    if s.windows.count() >= MAX_WINDOWS {
        return Err(CmdError::new(
            ErrorCode::Busy,
            format!("There are already {MAX_WINDOWS} windows."),
        ));
    }
    Ok(())
}

/// A window, as the commands answer.
#[derive(Debug, Clone, Copy, Serialize, JsonSchema)]
pub(crate) struct WindowOpened {
    pub window: WindowId,
    /// The tab it shows; none for a private tab to a script on a real world (R4).
    pub selected: Option<TabId>,
}

// ---- window.new -------------------------------------------------------------------------------

/// `window.new {}`: File > New Window, ⌘N.
pub(crate) struct WindowNew;

impl Command for WindowNew {
    const ID: &'static str = "window.new";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = UI_SCRIPT;
    type Params = NoParams;
    type Output = WindowOpened;

    fn available(s: &BrowserState) -> Result<(), DisabledReason> {
        windows_on(s)
    }

    fn examples() -> Vec<Example<NoParams>> {
        vec![Example::err(
            NoParams {},
            ErrorCode::Unavailable,
            "several windows are off (they are by default). With them on: a new window",
        )]
    }

    fn run(ctx: &mut Ctx<'_>, _: NoParams) -> Result<Outcome<WindowOpened>, CmdError> {
        room_for_one(ctx.state())?;
        let id = ctx.next_window_id();
        ctx.emit(Event::WindowOpened {
            id,
            space: ctx.state().spaces.current(),
            frame: None,
        });
        ctx.effect(Effect::OpenWindow { id, frame: None });
        let tab = open_blank(ctx);
        Ok(Outcome::Ready(WindowOpened {
            window: id,
            selected: Some(tab),
        }))
    }
}

// ---- window.focus -----------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct OneWindow {
    pub id: WindowId,
}

fn known(s: &BrowserState, id: WindowId) -> Result<WindowId, CmdError> {
    if s.windows.contains(id) {
        Ok(id)
    } else {
        Err(CmdError::not_found(format!("no window {}", id.0)))
    }
}

/// `window.focus {id}`: the window is in front now. From the app, because it became the active one
/// (nothing is asked of the app then); from a script, the app raises it.
pub(crate) struct WindowFocus;

impl Command for WindowFocus {
    const ID: &'static str = "window.focus";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = UI_SCRIPT;
    type Params = OneWindow;
    type Output = ();

    fn examples() -> Vec<Example<OneWindow>> {
        vec![
            Example::ok(OneWindow { id: WindowId(1) }, "the first window, in front"),
            Example::err(
                OneWindow { id: WindowId(99) },
                ErrorCode::NotFound,
                "no such window",
            ),
        ]
    }

    fn run(ctx: &mut Ctx<'_>, p: OneWindow) -> Result<Outcome<()>, CmdError> {
        let id = known(ctx.state(), p.id)?;
        if id != ctx.state().windows.front() {
            ctx.emit(Event::WindowFocused { id });
        }
        if ctx.surface() == Surface::Script {
            ctx.effect(Effect::FocusWindow { id });
        }
        Ok(Outcome::Ready(()))
    }
}

// ---- window.close, window.reopen ----------------------------------------------------------------

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct MaybeWindow {
    /// The window; the one in front when left out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<WindowId>,
}

/// `window.close {id?}`: ⇧⌘W and the red button, while another window is open.
pub(crate) struct WindowClose;

impl Command for WindowClose {
    const ID: &'static str = "window.close";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = UI_SCRIPT;
    type Params = MaybeWindow;
    type Output = ();

    fn examples() -> Vec<Example<MaybeWindow>> {
        vec![Example::err(
            MaybeWindow { id: None },
            ErrorCode::Unavailable,
            "the only window: closing it quits, which is the app's",
        )]
    }

    fn run(ctx: &mut Ctx<'_>, p: MaybeWindow) -> Result<Outcome<()>, CmdError> {
        let st = ctx.state();
        let id = known(st, p.id.unwrap_or(st.windows.front()))?;
        if !st.windows.several() {
            return Err(unavailable(LAST_WINDOW));
        }
        close_window(ctx, id);
        Ok(Outcome::Ready(()))
    }
}

/// Closes the window `id` and every tab in it. Another one is open.
fn close_window(ctx: &mut Ctx<'_>, id: WindowId) {
    let st = ctx.state();
    let Some(view) = st.window_view(id) else {
        return;
    };
    let kept = SessionWindow::capture(&view, &st.spaces);
    for strip in std::iter::once(view.strip).chain(view.parked.values()) {
        for tab in &strip.tabs {
            close_tab_events(ctx, tab);
        }
    }
    // A window of blank tabs is nothing to bring back.
    let worth_it = kept
        .tabs
        .iter()
        .chain(kept.spaces.iter().flat_map(|s| &s.tabs))
        .any(|t| t.url.is_some());
    ctx.emit(Event::WindowClosed {
        id,
        kept: worth_it.then(|| Box::new(kept)),
    });
    ctx.effect(Effect::CloseWindow { id });
}

/// `window.reopen {}`, the window only: the last window closed this run comes back where it was, its
/// tabs asleep but the one it shows.
pub(crate) struct WindowReopen;

impl Command for WindowReopen {
    const ID: &'static str = "window.reopen";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::UI;
    type Params = NoParams;
    type Output = WindowOpened;

    fn available(s: &BrowserState) -> Result<(), DisabledReason> {
        windows_on(s)
    }

    fn examples() -> Vec<Example<NoParams>> {
        vec![Example::err(
            NoParams {},
            ErrorCode::Unavailable,
            "several windows are off (they are by default). With them on: the last closed window",
        )]
    }

    fn run(ctx: &mut Ctx<'_>, _: NoParams) -> Result<Outcome<WindowOpened>, CmdError> {
        let st = ctx.state();
        room_for_one(st)?;
        let window = st
            .windows
            .last_closed()
            .cloned()
            .ok_or_else(|| unavailable("There is no closed window to bring back."))?;
        ctx.emit(Event::ClosedWindowTaken);
        let (id, selected) = open_saved(ctx, window)?;
        Ok(Outcome::Ready(WindowOpened {
            window: id,
            selected: Some(selected),
        }))
    }
}

/// Opens the saved window `window` in front, with its tabs, and answers its id and the tab it shows
/// (`window.reopen`, and `session.restore` for every window but the first).
pub(super) fn open_saved(
    ctx: &mut Ctx<'_>,
    window: SessionWindow,
) -> Result<(WindowId, TabId), CmdError> {
    let id = ctx.next_window_id();
    let frame = window.frame;
    ctx.emit(Event::WindowOpened {
        id,
        space: SpaceId::FIRST,
        frame,
    });
    ctx.effect(Effect::OpenWindow { id, frame });
    let now = ctx.now();
    let known = &ctx.state().spaces;
    let restored = window.restore_spaces(ctx.ids_mut(), now, known);
    let (_, selected) = fill_window(ctx, restored, SpaceId::FIRST)?;
    Ok((id, selected))
}

// ---- window.list --------------------------------------------------------------------------------

/// One window as a script sees it.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub(crate) struct ListedWindow {
    pub id: WindowId,
    /// Is it in front?
    pub front: bool,
    /// The space it shows.
    pub space: SpaceId,
    /// How many tabs it has, in all its spaces, that the caller may see (R4).
    pub tabs: usize,
    /// The tab it shows; none for one the caller may not see.
    pub selected: Option<TabId>,
    pub frame: Option<WindowFrame>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub(crate) struct Listed {
    /// The one open the longest first.
    pub windows: Vec<ListedWindow>,
}

/// `window.list {}`, SCRIPT, a query.
pub(crate) struct WindowList;

impl Command for WindowList {
    const ID: &'static str = "window.list";
    const KIND: Kind = Kind::Query;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::SCRIPT;
    type Params = NoParams;
    type Output = Listed;

    fn examples() -> Vec<Example<NoParams>> {
        vec![Example::ok(NoParams {}, "list the windows")]
    }

    fn run(ctx: &mut Ctx<'_>, _: NoParams) -> Result<Outcome<Listed>, CmdError> {
        let st = ctx.state();
        let seen = |tab: &&Tab| !hidden_from_script(ctx, tab);
        let windows = st
            .window_views()
            .iter()
            .map(|view| ListedWindow {
                id: view.id,
                front: view.id == st.windows.front(),
                space: view.space,
                tabs: std::iter::once(view.strip)
                    .chain(view.parked.values())
                    .flat_map(|strip| &strip.tabs)
                    .filter(seen)
                    .count(),
                selected: view.strip.selected_tab().filter(seen).map(|t| t.id),
                frame: view.frame,
            })
            .collect();
        Ok(Outcome::Ready(Listed { windows }))
    }
}

// ---- window.setFrame ----------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct FrameParams {
    pub id: WindowId,
    pub frame: WindowFrame,
}

/// `window.setFrame {id, frame}`, the window only: the person moved or resized it. The app sends it
/// once the window has been still for a moment, so it is one save per move.
pub(crate) struct WindowSetFrame;

impl Command for WindowSetFrame {
    const ID: &'static str = "window.setFrame";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::UI;
    type Params = FrameParams;
    type Output = ();

    fn examples() -> Vec<Example<FrameParams>> {
        let frame = WindowFrame {
            x: 40,
            y: 40,
            width: 1200,
            height: 800,
        };
        vec![
            Example::ok(
                FrameParams {
                    id: WindowId(1),
                    frame,
                },
                "the first window was moved",
            ),
            Example::err(
                FrameParams {
                    id: WindowId(1),
                    frame: WindowFrame { width: 3, ..frame },
                },
                ErrorCode::BadParams,
                "no window is 3 points wide",
            ),
        ]
    }

    fn run(ctx: &mut Ctx<'_>, p: FrameParams) -> Result<Outcome<()>, CmdError> {
        let id = known(ctx.state(), p.id)?;
        if !p.frame.sane() {
            return Err(CmdError::bad_params("frame: not a size a window can have"));
        }
        if ctx.state().window_view(id).and_then(|v| v.frame) != Some(p.frame) {
            ctx.emit(Event::WindowFramed { id, frame: p.frame });
        }
        Ok(Outcome::Ready(()))
    }
}

// ---- tab.moveToWindow -----------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct MoveToWindowParams {
    /// The tab; the selected one when left out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tab: Option<TabId>,
    /// The window it goes to, showing the same space; a new one when left out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window: Option<WindowId>,
    /// The place it takes among the tabs there, counted from 0; the end when left out. A pin stays
    /// among the pins.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<usize>,
    /// With split view on: the other page of its pair goes with it, and they stay a pair.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pair: bool,
}

/// `tab.moveToWindow {tab?, window?, to?, pair?}`: Tabs > Move Tab to New Window, and a tab dragged
/// out of its window. The tab is selected there, and that window comes to the front.
///
/// The only tab of a window has nowhere new to go, but it may join another window: the one it leaves
/// closes then (nothing of it is lost, so nothing is kept to reopen), or, with tabs in another space,
/// stays with a blank tab, as after `tab.close`.
pub(crate) struct TabMoveToWindow;

impl Command for TabMoveToWindow {
    const ID: &'static str = "tab.moveToWindow";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = UI_SCRIPT;
    type Params = MoveToWindowParams;
    type Output = WindowOpened;

    fn available(s: &BrowserState) -> Result<(), DisabledReason> {
        windows_on(s)
    }

    fn examples() -> Vec<Example<MoveToWindowParams>> {
        vec![Example::err(
            MoveToWindowParams::default(),
            ErrorCode::Unavailable,
            "several windows are off (they are by default). With them on: the selected tab gets a window of its own",
        )]
    }

    fn run(ctx: &mut Ctx<'_>, p: MoveToWindowParams) -> Result<Outcome<WindowOpened>, CmdError> {
        let st = ctx.state();
        let tab = target(ctx, p.tab)?;
        // The window the call is about: the engine runs it for the window that holds the tab.
        let strip = &st.strip;
        if strip.get(tab.id).is_none() {
            return Err(unavailable("This tab is not in the Space on screen."));
        }
        let pair = strip
            .pair_of(tab.id)
            .filter(|_| p.pair && st.settings.flags.split_view)
            .copied();
        let going = pair.map_or(vec![tab.id], |pair| vec![pair.left, pair.right]);
        let empties = strip.tabs.len() == going.len();
        let space = st.spaces.current();
        let from = st.windows.current();
        let window = match p.window {
            Some(id) => {
                let view = st
                    .window_view(known(st, id)?)
                    .filter(|v| v.id != from)
                    .ok_or_else(|| unavailable("The tab is in that window already."))?;
                // Its page lives on the data store of its space.
                if view.space != space {
                    return Err(unavailable(OTHER_SPACE));
                }
                if empties && st.parked.values().any(|s| !s.tabs.is_empty()) {
                    leave_a_blank_tab(ctx);
                }
                id
            }
            None if empties && pair.is_some() => {
                return Err(unavailable(ONLY_TABS));
            }
            None if empties => return Err(unavailable(ONLY_TAB)),
            None => {
                room_for_one(st)?;
                let id = ctx.next_window_id();
                ctx.emit(Event::WindowOpened {
                    id,
                    space,
                    frame: None,
                });
                ctx.effect(Effect::OpenWindow { id, frame: None });
                id
            }
        };
        for tab in &going {
            ctx.emit(Event::TabMovedToWindow { tab: *tab, window });
        }
        if strip.selected.is_some_and(|id| going.contains(&id)) {
            show_the_next(ctx, strip, &going);
        }
        if p.window.is_some() {
            ctx.emit(Event::WindowFocused { id: window });
            ctx.effect(Effect::FocusWindow { id: window });
            if empties && st.parked.values().all(|s| s.tabs.is_empty()) {
                ctx.emit(Event::WindowClosed {
                    id: from,
                    kept: None,
                });
                ctx.effect(Effect::CloseWindow { id: from });
            }
        }
        // From here the state's own strip is the one it went to.
        if let Some(pair) = pair {
            ctx.emit(Event::SplitMade {
                left: pair.left,
                right: pair.right,
            });
            ctx.emit(Event::SplitResized {
                tab: pair.left,
                permille: pair.permille,
            });
            if pair.axis != SplitAxis::Columns {
                ctx.emit(Event::SplitRotated { tab: pair.left });
            }
        }
        if let (Some(to), Some(first)) = (p.to, going.first()) {
            ctx.emit(Event::TabMoved { id: *first, to });
        }
        ctx.emit(Event::TabSelected {
            id: tab.id,
            at: ctx.now(),
        });
        wake(ctx, None, tab);
        if let Some(other) = pair
            .and_then(|pair| pair.partner(tab.id))
            .and_then(|id| strip.get(id))
        {
            wake(ctx, None, other);
        }
        Ok(Outcome::Ready(WindowOpened {
            window,
            selected: (!(tab.private && script_on_real_world(ctx))).then_some(tab.id),
        }))
    }
}

/// The strip on screen is about to lose its last tab, and its window stays: a blank tab, shown.
fn leave_a_blank_tab(ctx: &mut Ctx<'_>) {
    let id = ctx.next_tab_id();
    let mut tab = Tab::new(id, ctx.now());
    if ctx.surface() == Surface::Script {
        tab.origin = TabOrigin::Bench;
    }
    ctx.emit(Event::TabOpened(tab));
    ctx.emit(Event::TabSelected { id, at: ctx.now() });
}

/// `gone`, the selected tab of `strip` among them, left it: the other page of its pair, else its
/// neighbour, is what that window shows, and is woken. As `tab.close` chooses.
fn show_the_next(ctx: &mut Ctx<'_>, strip: &Strip, gone: &[TabId]) {
    let partner = strip
        .on_screen(ctx.state().settings.flags.split_view)
        .partner;
    let mut after = strip.clone();
    for id in gone {
        after.take(*id);
    }
    after.pairs_hold();
    let next = partner
        .and_then(|p| after.get(p))
        .or_else(|| after.selected_tab());
    if let Some(next) = next {
        ctx.emit(Event::TabSelected {
            id: next.id,
            at: ctx.now(),
        });
        wake(ctx, None, next);
        wake_partner(ctx, &after, next.id, None);
    }
}
