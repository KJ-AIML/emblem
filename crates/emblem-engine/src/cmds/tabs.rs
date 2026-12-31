//! `tabs.*`: the lifecycle of all the tabs (R1). `lifecycle::tick` decides which `Background`
//! tabs sleep; each one gets `TabLife Sleeping` and `DestroyView {snapshot: true}` (the web
//! engine keeps a picture of the page and its state, for `RestoreView`).
//!
//! The tick is computed from the state as it is when the command runs, so a tab the person
//! selected since the last tick is never put to sleep (the selected tab never sleeps).
//!
//! It does so for every window (#29): what each has on screen stays awake.
//!
//! A tab an agent session works in stays awake too, on screen or not (`Ctx::agent_keeps_awake`).
//!
//! It walks the spaces that are not shown too (P5, `BrowserState::parked`): their tabs sleep by the
//! same rule and the same exemptions, and the tab a parked space remembers as selected is just a
//! tab there (`lifecycle::tick_parked`). Their pins already went to sleep when the space was left.

use emblem_domain::tabs::lifecycle::{self, Transition};
use emblem_domain::{Event, Life, Pressure};
use emblem_primitives::{DisabledReason, TabId};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{NoParams, test_world_only};
use crate::{
    Access, CmdError, Command, CommandSpec, Ctx, Effect, Example, Kind, Outcome, Surfaces, spec,
};

pub(super) fn all() -> Vec<CommandSpec> {
    vec![
        spec::<TabsTick>(),
        spec::<TabsMemoryPressure>(),
        spec::<TabsPressureForTest>(),
    ]
}

/// The tabs a tick put to sleep, oldest first.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub(crate) struct Slept {
    pub slept: Vec<TabId>,
}

/// Puts to sleep the tabs that `lifecycle::tick` says are due under `pressure`.
fn sleep_due(ctx: &mut Ctx<'_>, pressure: Pressure) -> Slept {
    let st = ctx.state();
    let now = ctx.now();
    let mut due = Vec::new();
    for window in st.window_views() {
        due.extend(lifecycle::tick(window.strip, now, &st.settings, pressure));
        for strip in window.parked.values() {
            due.extend(lifecycle::tick_parked(strip, now, &st.settings, pressure));
        }
    }
    let mut slept = Vec::new();
    for t in due {
        if let Transition::Sleep(id) = t
            && !ctx.agent_keeps_awake(id, pressure)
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
            slept.push(id);
        }
    }
    Slept { slept }
}

/// `tabs.tick {}`, INTERNAL: the app runs it every 30 s.
pub(crate) struct TabsTick;

impl Command for TabsTick {
    const ID: &'static str = "tabs.tick";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::INTERNAL;
    type Params = NoParams;
    type Output = Slept;

    fn examples() -> Vec<Example<NoParams>> {
        vec![Example::ok(NoParams {}, "sleep the tabs that are due")]
    }

    fn run(ctx: &mut Ctx<'_>, _: NoParams) -> Result<Outcome<Slept>, CmdError> {
        let pressure = ctx.state().pressure;
        Ok(Outcome::Ready(sleep_due(ctx, pressure)))
    }
}

/// How tight memory is, on the wire (`Pressure`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Level {
    Normal,
    Warning,
    Critical,
}

impl From<Level> for Pressure {
    fn from(l: Level) -> Pressure {
        match l {
            Level::Normal => Pressure::Normal,
            Level::Warning => Pressure::Warning,
            Level::Critical => Pressure::Critical,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct PressureParams {
    pub level: Level,
}

/// Sets the pressure (`Event::PressureChanged`, kept for the later ticks) and ticks under it.
fn pressure(ctx: &mut Ctx<'_>, level: Level) -> Slept {
    let pressure = Pressure::from(level);
    ctx.emit(Event::PressureChanged(pressure));
    sleep_due(ctx, pressure)
}

fn pressure_examples() -> Vec<Example<PressureParams>> {
    vec![
        Example::ok(
            PressureParams {
                level: Level::Warning,
            },
            "memory is getting tight: sleep sooner",
        ),
        Example::ok(
            PressureParams {
                level: Level::Critical,
            },
            "sleep every background tab now",
        ),
        Example::ok(
            PressureParams {
                level: Level::Normal,
            },
            "back to normal",
        ),
    ]
}

/// `tabs.memoryPressure {level}`, INTERNAL: the app's answer to the OS memory signal.
pub(crate) struct TabsMemoryPressure;

impl Command for TabsMemoryPressure {
    const ID: &'static str = "tabs.memoryPressure";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::INTERNAL;
    type Params = PressureParams;
    type Output = Slept;

    fn examples() -> Vec<Example<PressureParams>> {
        pressure_examples()
    }

    fn run(ctx: &mut Ctx<'_>, p: PressureParams) -> Result<Outcome<Slept>, CmdError> {
        Ok(Outcome::Ready(pressure(ctx, p.level)))
    }
}

/// `tabs.pressureForTest {level}`, SCRIPT, test worlds only: what `tabs.memoryPressure` does,
/// for `emblem-bench pressure`.
pub(crate) struct TabsPressureForTest;

impl Command for TabsPressureForTest {
    const ID: &'static str = "tabs.pressureForTest";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::SCRIPT;
    type Params = PressureParams;
    type Output = Slept;

    fn available(s: &emblem_domain::BrowserState) -> Result<(), DisabledReason> {
        test_world_only(s.world_is_test)
    }

    fn examples() -> Vec<Example<PressureParams>> {
        pressure_examples()
    }

    fn run(ctx: &mut Ctx<'_>, p: PressureParams) -> Result<Outcome<Slept>, CmdError> {
        Ok(Outcome::Ready(pressure(ctx, p.level)))
    }
}
