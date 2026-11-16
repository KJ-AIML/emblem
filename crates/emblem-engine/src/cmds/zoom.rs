//! Page zoom: `page.zoom {step, id?}` (`⌘+`, `⌘-`, `⌘0`; the window only) and the level a page is
//! given when it commits.
//!
//! The levels, the steps and what is remembered are `emblem_domain::zoom` (a tenth bigger or
//! smaller a press, 30 % to 500 %, per tab and per site, in memory only: a private tab has a level
//! of its own for a site). The command changes the tab's level and its site's, and asks the web
//! engine to show it (`Effect::SetPageZoom`, `WKWebView.pageZoom`). A page that commits (a tab
//! that went to another site, a view that was made again after the tab slept) is given its site's
//! level (`on_commit`): sent whenever either the site or the view is off actual size, never for a
//! page at actual size in a view that was already there.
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
            if let Some(host) = site_of(tab) {
                ctx.emit(Event::SiteZoomed {
                    private: tab.private,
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

/// The page of `tab` committed at `url` (`tab.webEvent`): it gets the level of its site. The tab's
/// level follows it, and the view is asked for it whenever the site or the view is off actual size
/// (see the module docs).
pub(super) fn on_commit(ctx: &mut Ctx<'_>, tab: &Tab, url: &SiteUrl) {
    let want = url
        .host_str()
        .map_or(DEFAULT, |host| ctx.state().zoom.of_site(tab.private, host));
    let have = ctx.state().zoom.of_tab(tab.id);
    if want != have {
        ctx.emit(Event::TabZoomed {
            id: tab.id,
            permille: want,
        });
    }
    if (want != DEFAULT || have != DEFAULT) && tab.life.has_view() {
        ctx.effect(Effect::SetPageZoom {
            tab: tab.id,
            permille: want,
        });
    }
}
