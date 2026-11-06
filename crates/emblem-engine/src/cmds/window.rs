//! `window.*`: the window. `window.toggleTabsPosition` (the window only) and `window.probe` (what
//! a script sees of the tabs).

use emblem_blueprint::TabsPosition;
use emblem_domain::{Event, Life};
use emblem_primitives::TabId;
use schemars::JsonSchema;
use serde::Serialize;

use super::NoParams;
use crate::{Access, CmdError, Command, CommandSpec, Ctx, Example, Kind, Outcome, Surfaces, spec};

pub(super) fn all() -> Vec<CommandSpec> {
    vec![spec::<WindowToggleTabsPosition>(), spec::<WindowProbe>()]
}

/// `window.toggleTabsPosition {}`, UI only: the tab strip moves between the top and the left
/// (`SettingsChanged`, so it is saved). Answers the new position.
pub(crate) struct WindowToggleTabsPosition;

impl Command for WindowToggleTabsPosition {
    const ID: &'static str = "window.toggleTabsPosition";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::UI;
    type Params = NoParams;
    type Output = TabsPosition;

    fn examples() -> Vec<Example<NoParams>> {
        vec![Example::ok(NoParams {}, "tabs on top, or on the left")]
    }

    fn run(ctx: &mut Ctx<'_>, _: NoParams) -> Result<Outcome<TabsPosition>, CmdError> {
        let mut settings = ctx.state().settings.clone();
        settings.tabs_position = match settings.tabs_position {
            TabsPosition::Top => TabsPosition::Left,
            TabsPosition::Left => TabsPosition::Top,
        };
        let now = settings.tabs_position;
        ctx.emit(Event::SettingsChanged(settings));
        Ok(Outcome::Ready(now))
    }
}

/// A tab's life on the wire: the same form as `Life`'s own (`"active"`,
/// `{"crashed":{"auto_reloaded":true}}`).
#[derive(Debug, Clone, Copy, Serialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub(crate) enum ProbeLife {
    Record,
    Active,
    Background,
    Sleeping,
    Crashed { auto_reloaded: bool },
}

impl From<Life> for ProbeLife {
    fn from(l: Life) -> ProbeLife {
        match l {
            Life::Record => ProbeLife::Record,
            Life::Active => ProbeLife::Active,
            Life::Background => ProbeLife::Background,
            Life::Sleeping => ProbeLife::Sleeping,
            Life::Crashed { auto_reloaded } => ProbeLife::Crashed { auto_reloaded },
        }
    }
}

/// One tab as a script sees it.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub(crate) struct ProbeTab {
    pub id: TabId,
    pub title: String,
    /// Without credentials.
    pub url: Option<String>,
    pub life: ProbeLife,
    pub pinned: bool,
    pub private: bool,
}

/// What `window.probe` answers.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub(crate) struct Probe {
    /// In strip order.
    pub tabs: Vec<ProbeTab>,
    /// `null` when nothing is selected, or the selected tab is not shown.
    pub selected: Option<TabId>,
}

/// `window.probe {}`, SCRIPT, a query: the tabs, in order, and which one is selected. R4: a
/// private tab is left out (and is not named as the selection) unless the world is a test world.
pub(crate) struct WindowProbe;

impl Command for WindowProbe {
    const ID: &'static str = "window.probe";
    const KIND: Kind = Kind::Query;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::SCRIPT;
    type Params = NoParams;
    type Output = Probe;

    fn examples() -> Vec<Example<NoParams>> {
        vec![Example::ok(NoParams {}, "list the tabs")]
    }

    fn run(ctx: &mut Ctx<'_>, _: NoParams) -> Result<Outcome<Probe>, CmdError> {
        let st = ctx.state();
        let shown = |private: bool| !private || st.world_is_test;
        let tabs = st
            .strip
            .tabs
            .iter()
            .filter(|t| shown(t.private))
            .map(|t| ProbeTab {
                id: t.id,
                title: t.title.clone(),
                url: t.url.as_ref().map(|u| u.display_without_credentials()),
                life: t.life.into(),
                pinned: t.pinned,
                private: t.private,
            })
            .collect();
        let selected = st
            .strip
            .selected_tab()
            .filter(|t| shown(t.private))
            .map(|t| t.id);
        Ok(Outcome::Ready(Probe { tabs, selected }))
    }
}
