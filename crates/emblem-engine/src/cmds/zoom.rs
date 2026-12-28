//! Page zoom: `page.zoom {step, id?}` (`⌘+`, `⌘-`, `⌘0`), the level a page is given when it
//! commits, and the list of zoomed sites in Settings: `zoom.remove {host}` and `zoom.clear {}`. All
//! three are the window's only.
//!
//! The levels, the steps and what is remembered are `emblem_domain::zoom` (a tenth bigger or
//! smaller a press, 30 % to 500 %, per tab and per site; the sites' are written, #9). The command
//! changes the tab's level and, for a normal tab, its site's, and asks the web engine to show it
//! (`Effect::SetPageZoom`). **A private or bench tab remembers no site** (`site_of`): its level is
//! the tab's own (the view keeps it through the tab's navigations), and nothing outlives the tab.
//!
//! A view is made at actual size, so the engine follows every view it makes (`CreateView`,
//! `RestoreView`, `AdoptView`, `CreateReaderView`) with the level the tab belongs at
//! (`Engine::zoom_a_new_view`): a normal tab's site's, a private tab's own. A page that commits on
//! another site in a normal tab is given that site's level (`on_commit`).
//!
//! **A site taken off the list goes back to actual size at once** in every open tab on it, in any
//! space (`to_actual_size`). A private tab keeps its own level: it never had the site's.
//!
//! An Emblem page (history, settings, ...) is drawn by the window and has no web page to zoom:
//! `Unavailable`. A reading view is a web view, and zooms (for the tab only: it has no site).

use emblem_domain::zoom::{self, DEFAULT};
use emblem_domain::{Event, Life, Persistence, Tab};
use emblem_primitives::{ErrorCode, SiteUrl, TabId};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{NoParams, target};
use crate::{
    Access, CmdError, Command, CommandSpec, Ctx, Effect, Example, Kind, Outcome, Surfaces, spec,
};

pub(super) fn all() -> Vec<CommandSpec> {
    vec![
        spec::<PageZoom>(),
        spec::<ZoomRemove>(),
        spec::<ZoomClear>(),
    ]
}

/// What a zoom key does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Step {
    /// `⌘+`.
    In,
    /// `⌘-`.
    Out,
    /// `⌘0`: actual size.
    Reset,
}

impl From<Step> for zoom::Step {
    fn from(step: Step) -> zoom::Step {
        match step {
            Step::In => zoom::Step::In,
            Step::Out => zoom::Step::Out,
            Step::Reset => zoom::Step::Reset,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ZoomParams {
    pub step: Step,
    /// The selected tab when left out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<TabId>,
}

/// What `page.zoom` answers.
#[derive(Debug, Clone, Copy, Serialize, JsonSchema)]
pub(crate) struct Zoomed {
    /// The level the page is at now, as a percent (110 after one `⌘+`).
    pub percent: u16,
}

/// Does `tab` share its sites' levels? Not a private or a bench tab (R4): it neither sets nor reads
/// one.
fn shares_levels(tab: &Tab) -> bool {
    tab.persistence() == Persistence::Always
}

/// The site a tab's zoom is remembered for: the host of a web page; none for a blank tab or an
/// Emblem address (a reading view), whose zoom is the tab's alone, and none for a private tab.
fn site_of(tab: &Tab) -> Option<&str> {
    tab.url
        .as_ref()
        .filter(|u| shares_levels(tab) && !u.is_internal())
        .and_then(SiteUrl::host_str)
}

/// `page.zoom {step, id?}`: see the module docs.
pub(crate) struct PageZoom;

impl Command for PageZoom {
    const ID: &'static str = "page.zoom";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::UI;
    type Params = ZoomParams;
    type Output = Zoomed;

    fn examples() -> Vec<Example<ZoomParams>> {
        vec![
            Example::ok(
                ZoomParams {
                    step: Step::In,
                    id: None,
                },
                "⌘+: a tenth bigger",
            ),
            Example::ok(
                ZoomParams {
                    step: Step::Out,
                    id: None,
                },
                "⌘-: a tenth smaller",
            ),
            Example::ok(
                ZoomParams {
                    step: Step::Reset,
                    id: Some(TabId(1)),
                },
                "⌘0: actual size, for tab 1",
            ),
            Example::err(
                ZoomParams {
                    step: Step::In,
                    id: Some(TabId(99)),
                },
                ErrorCode::NotFound,
                "no such tab",
            ),
        ]
    }

    fn run(ctx: &mut Ctx<'_>, p: ZoomParams) -> Result<Outcome<Zoomed>, CmdError> {
        let tab = target(ctx, p.id)?;
        if tab.life == Life::Internal {
            return Err(CmdError::new(
                ErrorCode::Unavailable,
                "an Emblem page has no web page to zoom",
            ));
        }
        let have = ctx.state().zoom.of_tab(tab.id);
        let want = zoom::stepped(have, p.step.into());
        if want != have {
            ctx.emit(Event::TabZoomed {
                id: tab.id,
                permille: want,
            });
            if let Some(host) = site_of(tab) {
                // A full list: the site zoomed longest ago gives way, and its row goes.
                if want != DEFAULT
                    && let Some(oldest) = ctx.state().zoom.to_make_room(host)
                {
                    ctx.emit(Event::SiteZoomForgotten {
                        host: oldest.to_owned(),
                    });
                }
                ctx.emit(Event::SiteZoomed {
                    tab: tab.id,
                    host: host.to_owned(),
                    permille: want,
                    at: ctx.now(),
                });
            }
            if tab.life.has_view() {
                ctx.effect(Effect::SetPageZoom {
                    tab: tab.id,
                    permille: want,
                });
            }
        }
        Ok(Outcome::Ready(Zoomed { percent: want / 10 }))
    }
}

// ---- the list in Settings -----------------------------------------------------------------------

/// Every open tab on a site `forgotten` names shows it at actual size from now on.
fn to_actual_size(ctx: &mut Ctx<'_>, forgotten: impl Fn(&str) -> bool) {
    let state = ctx.state();
    for tab in state.tabs_everywhere() {
        if state.zoom.of_tab(tab.id) == DEFAULT || !site_of(tab).is_some_and(&forgotten) {
            continue;
        }
        ctx.emit(Event::TabZoomed {
            id: tab.id,
            permille: DEFAULT,
        });
        if tab.life.has_view() {
            ctx.effect(Effect::SetPageZoom {
                tab: tab.id,
                permille: DEFAULT,
            });
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RemoveParams {
    /// The site, as the list has it.
    pub host: String,
}

/// `zoom.remove {host}`, UI: the site is at actual size again and off the list.
pub(crate) struct ZoomRemove;

impl Command for ZoomRemove {
    const ID: &'static str = "zoom.remove";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::UI;
    type Params = RemoveParams;
    type Output = NoParams;

    fn examples() -> Vec<Example<RemoveParams>> {
        vec![
            Example::ok(
                RemoveParams {
                    host: "news.example".to_owned(),
                },
                "the \u{00d7} of a site in Settings > Privacy > Zoomed sites",
            ),
            Example::err(
                RemoveParams {
                    host: "nothing.example".to_owned(),
                },
                ErrorCode::NotFound,
                "a site that is not zoomed",
            ),
        ]
    }

    fn run(ctx: &mut Ctx<'_>, p: RemoveParams) -> Result<Outcome<NoParams>, CmdError> {
        if ctx.state().zoom.site(&p.host).is_none() {
            return Err(CmdError::not_found("that site is not zoomed any more"));
        }
        to_actual_size(ctx, |host| host == p.host);
        ctx.emit(Event::SiteZoomForgotten { host: p.host });
        Ok(Outcome::Ready(NoParams {}))
    }
}

/// `zoom.clear {}`, UI: every site is at actual size again, and the list is empty.
pub(crate) struct ZoomClear;

impl Command for ZoomClear {
    const ID: &'static str = "zoom.clear";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::UI;
    type Params = NoParams;
    type Output = NoParams;

    fn examples() -> Vec<Example<NoParams>> {
        vec![Example::ok(
            NoParams {},
            "Clear in Settings > Privacy > Zoomed sites, after it asked",
        )]
    }

    fn run(ctx: &mut Ctx<'_>, _: NoParams) -> Result<Outcome<NoParams>, CmdError> {
        to_actual_size(ctx, |_| true);
        // Also with an empty list: a row on disk that could not be read at launch goes too.
        ctx.emit(Event::SiteZoomsCleared);
        Ok(Outcome::Ready(NoParams {}))
    }
}

/// The page of `tab` committed at `url` (`tab.webEvent`): a normal tab's page gets the level of its
/// site, and the tab's level follows it. A private tab keeps its own (the view does, across its
/// navigations). A view that was just made has its level already (`Engine::zoom_a_new_view`).
pub(super) fn on_commit(ctx: &mut Ctx<'_>, tab: &Tab, url: &SiteUrl) {
    if !shares_levels(tab) {
        return;
    }
    let want = url
        .host_str()
        .map_or(DEFAULT, |host| ctx.state().zoom.of_site(host));
    if want == ctx.state().zoom.of_tab(tab.id) {
        return;
    }
    ctx.emit(Event::TabZoomed {
        id: tab.id,
        permille: want,
    });
    if tab.life.has_view() {
        ctx.effect(Effect::SetPageZoom {
            tab: tab.id,
            permille: want,
        });
    }
}

/// The level a new view of `tab` belongs at: a normal tab's site's (a tab with no web address, a
/// reading view, is at its own level), a private or bench tab's own.
pub(crate) fn level_for_new_view(state: &emblem_domain::BrowserState, tab: &Tab) -> u16 {
    if !shares_levels(tab) || tab.is_reader() {
        return state.zoom.of_tab(tab.id);
    }
    site_of(tab).map_or(DEFAULT, |host| state.zoom.of_site(host))
}
