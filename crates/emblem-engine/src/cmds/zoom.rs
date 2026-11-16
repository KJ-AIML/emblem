//! Page zoom: `page.zoom {step, id?}` (`⌘+`, `⌘-`, `⌘0`; the window only) and the level a page is
//! given when it commits.
//!
//! The levels, the steps and what is remembered are `emblem_domain::zoom` (a tenth bigger or
//! smaller a press, 30 % to 500 %, per tab and per site, in memory only). The command changes the
//! tab's level and, for a normal tab, its site's, and asks the web engine to show it
//! (`Effect::SetPageZoom`, `WKWebView.pageZoom`). **A private tab remembers no site**: its level is
//! the tab's own (the view keeps it through the tab's navigations), and nothing outlives the tab.
//!
//! A view is made at actual size, so the engine follows every view it makes (`CreateView`,
//! `RestoreView`, `AdoptView`, `CreateReaderView`) with the level the tab belongs at
//! (`Engine::zoom_a_new_view`): a normal tab's site's, a private tab's own. A page that commits on
//! another site in a normal tab is given that site's level (`on_commit`).
//!
//! An Emblem page (history, settings, ...) is drawn by the window and has no web page to zoom:
//! `Unavailable`. A reading view is a web view, and zooms (for the tab only: it has no site).

use emblem_domain::zoom::{self, DEFAULT};
use emblem_domain::{Event, Life, Tab};
use emblem_primitives::{ErrorCode, SiteUrl, TabId};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::target;
use crate::{
    Access, CmdError, Command, CommandSpec, Ctx, Effect, Example, Kind, Outcome, Surfaces, spec,
};

pub(super) fn all() -> Vec<CommandSpec> {
    vec![spec::<PageZoom>()]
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

/// The site a tab's zoom is remembered for: the host of a web page; none for a blank tab or an
/// Emblem address (a reading view), whose zoom is the tab's alone.
fn site_of(tab: &Tab) -> Option<&str> {
    tab.url
        .as_ref()
        .filter(|u| !u.is_internal())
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
            // A private tab remembers no site.
            if !tab.private
                && let Some(host) = site_of(tab)
            {
                ctx.emit(Event::SiteZoomed {
                    host: host.to_owned(),
                    permille: want,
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

/// The page of `tab` committed at `url` (`tab.webEvent`): a normal tab's page gets the level of its
/// site, and the tab's level follows it. A private tab keeps its own (the view does, across its
/// navigations). A view that was just made has its level already (`Engine::zoom_a_new_view`).
pub(super) fn on_commit(ctx: &mut Ctx<'_>, tab: &Tab, url: &SiteUrl) {
    if tab.private {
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
/// reading view, is at its own level), a private tab's own.
pub(crate) fn level_for_new_view(state: &emblem_domain::BrowserState, tab: &Tab) -> u16 {
    if tab.private || tab.is_reader() {
        return state.zoom.of_tab(tab.id);
    }
    site_of(tab).map_or(DEFAULT, |host| state.zoom.of_site(host))
}
