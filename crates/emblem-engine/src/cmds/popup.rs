//! Pages that open tabs, the pop-up ledger, and links for other apps (inv #9, Search's "a peek or
//! link opened from it shares that store").
//!
//! - `WebEvent::Opened` (from `tab.webEvent`, `on_opened`): a page asked for a new window.
//!   - It opens as a tab when the person clicked or pressed a key on the opener within
//!     `popups::GESTURE_WINDOW_MS` (`gesture`, the web engine's ledger), or when the opener's
//!     site (its registrable domain) is in `Settings::popup_sites`. The tab goes right after its
//!     opener and inherits its `private` and its origin (a bench tab's pop-up is a bench tab). It
//!     is selected unless it was a ⌘-click (`background`), the opener is not the selected tab
//!     (a page off screen never takes the screen), or it is a bench tab. It remembers its opener
//!     (`Tab::opener`), so its page may close it (`window.close()`). Its view is the pending one
//!     the web engine made (`AdoptView`: after a gesture, or from an allowed site, which the web
//!     engine mirrors, so the page's `window.open` returns a live window), or, when there is none
//!     (`surface: None`: a ⌘-click, "Open … in New Tab" from the page's context menu, a pop-up
//!     past the web engine's cap), a new one on the opener's store (`CreateView
//!     {share_store_with}`). A tab made that way has no `window.opener` link back to the page that
//!     opened it: accepted, the price of never making a view for a pop-up the person did not
//!     ask for. A page of a space that is not on screen (one the person left, or an agent
//!     session's) opens its tab the same way (#183): beside the page, in that space and on its
//!     store, in the background. The person's space and selection stay as they are.
//!   - Anything else is blocked: the pop-up is listed on the opener (`Event::PopupBlocked`, with
//!     a fresh `PopupId`, runtime only, at most `BLOCKED_CAP`). The web engine makes no view for
//!     a pop-up without a gesture; should one come anyway, it is destroyed (`RejectView`).
//!   - A pending view whose opener is gone, or shows an internal page now, or that would load an
//!     internal page, is rejected and nothing is listed. Every pending view gets exactly one
//!     answer.
//! - `WebEvent::ExternalScheme` (`on_external`): `mailto:` and `tel:` after a gesture are
//!   `OpenExternal`. Any other scheme after a gesture asks first: "Open <app> to handle this
//!   link?" waits on the tab (`dialog::queue_external`), and only **Open** sends it
//!   (`OpenExternal {confirmed: true}`). Without a gesture nothing opens and nothing asks.
//! - `popup.open {tab, id}`, UI: opens the entry `id` of the tab's blocked list in a new tab
//!   after it, selected, and takes it off the list. An id, not a position: the list moves as a
//!   page keeps adding to it, and **Open** must open what the person saw.
//! - `popup.allowSite {tab}`, UI: **Always allow**, the tab's registrable domain goes into
//!   `Settings::popup_sites` (`Event::PopupSiteAllowed`, written). Refused for a tab that never
//!   reaches the disk, a private or a bench tab (R4: such a tab leaves nothing behind, not even
//!   its site in the settings).

use emblem_domain::popups::{self, BlockedPopup};
use emblem_domain::{Event, ExternalUrl, Life, Persistence, Tab, TabOrigin};
use emblem_primitives::{ErrorCode, PopupId, SiteUrl, SurfaceId, TabId};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::tab::Opened;
use super::target;
use crate::{
    Access, CmdError, Command, CommandSpec, Ctx, Effect, Example, Kind, Outcome, Surfaces, spec,
};

pub(super) fn all() -> Vec<CommandSpec> {
    vec![spec::<PopupOpen>(), spec::<PopupAllowSite>()]
}

/// What a page asked for in `WebEvent::Opened`.
pub(super) struct Request {
    pub opener: TabId,
    pub surface: Option<SurfaceId>,
    pub url: Option<SiteUrl>,
    pub gesture: bool,
    pub background: bool,
}

/// `WebEvent::Opened` (see the module docs).
pub(super) fn on_opened(ctx: &mut Ctx<'_>, r: Request) {
    let reject = |ctx: &mut Ctx<'_>| {
        if let Some(surface) = r.surface {
            ctx.effect(Effect::RejectView { surface });
        }
    };
    // In whichever space it is.
    let state = ctx.state();
    let Some(opener) = state
        .strip_holding(r.opener)
        .and_then(|strip| strip.get(r.opener))
    else {
        return reject(ctx);
    };
    // An internal page has no web page that could open anything (a late report), and a web
    // page never opens an internal one.
    if opener.life == Life::Internal || r.url.as_ref().is_some_and(SiteUrl::is_internal) {
        return reject(ctx);
    }
    let allowed_site = opener
        .url
        .as_ref()
        .and_then(popups::site_of)
        .is_some_and(|site| ctx.state().settings.popup_sites.contains(&site));
    if !(r.gesture || allowed_site) {
        reject(ctx);
        let id = ctx.next_popup_id();
        ctx.emit(Event::PopupBlocked {
            tab: opener.id,
            popup: BlockedPopup { id, url: r.url },
        });
        return;
    }
    if r.surface.is_none() && r.url.is_none() {
        return; // a ⌘-click on nothing a tab can load
    }
    let select = !r.background && ctx.state().strip.selected == Some(opener.id);
    open_from(ctx, opener, r.url, r.surface, select);
}

/// Opens a tab from `opener` right after it: `private` and the origin are the opener's, the view
/// is the pending `surface` or a new one on the opener's store. Answers the new tab.
fn open_from(
    ctx: &mut Ctx<'_>,
    opener: &Tab,
    url: Option<SiteUrl>,
    surface: Option<SurfaceId>,
    select: bool,
) -> TabId {
    let strip = &ctx.state().strip;
    // Where `TabOpened` puts it (after the selected tab), and where it belongs. An opener of a space
    // that is not on screen has no place here: `TabOpened` puts the tab right after it there.
    let lands = strip
        .selected
        .and_then(|s| strip.position(s))
        .map_or(strip.tabs.len(), |i| i + 1);
    let belongs = strip.position(opener.id).map(|i| i + 1);
    let id = ctx.next_tab_id();
    let mut tab = Tab::new(id, ctx.now());
    tab.url = url.clone();
    tab.private = opener.private;
    tab.origin = opener.origin;
    tab.opener = Some(opener.id);
    ctx.emit(Event::TabOpened(tab));
    if let Some(to) = belongs
        && to != lands
    {
        ctx.emit(Event::TabMoved { id, to });
    }
    // A bench tab never takes the selection.
    if select && opener.origin != TabOrigin::Bench {
        ctx.emit(Event::TabSelected { id, at: ctx.now() });
    }
    ctx.effect(match surface {
        Some(surface) => Effect::AdoptView { tab: id, surface },
        None => Effect::CreateView {
            tab: id,
            url,
            private: opener.private,
            share_store_with: Some(opener.id),
            store: super::store_key_for(ctx.state(), opener),
        },
    });
    id
}

/// `WebEvent::ExternalScheme` of `tab` (see the module docs).
pub(super) fn on_external(ctx: &mut Ctx<'_>, tab: TabId, url: ExternalUrl, gesture: bool) {
    // Only in the space on screen, on purpose: a page nobody looks at starts no other app.
    let Some(tab) = ctx.state().strip.get(tab) else {
        return;
    };
    if !gesture {
        return;
    }
    if url.opens_without_asking() {
        ctx.effect(Effect::OpenExternal {
            url,
            confirmed: false,
        });
    } else {
        super::dialog::queue_external(ctx, tab, url);
    }
}

// ---- popup.open -------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct OpenParams {
    /// The tab whose blocked list it is.
    pub tab: TabId,
    /// The entry (`BlockedPopup::id`).
    pub id: PopupId,
}

/// `popup.open {tab, id}`, UI: **Open** on a blocked pop-up (see the module docs). `NotFound`
/// for a tab or an entry that is not there (any more).
pub(crate) struct PopupOpen;

impl Command for PopupOpen {
    const ID: &'static str = "popup.open";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::UI;
    type Params = OpenParams;
    type Output = Opened;

    fn examples() -> Vec<Example<OpenParams>> {
        vec![
            Example::ok(
                OpenParams {
                    tab: TabId(1),
                    id: PopupId(1),
                },
                "open tab 1's blocked pop-up 1",
            ),
            Example::err(
                OpenParams {
                    tab: TabId(1),
                    id: PopupId(99),
                },
                ErrorCode::NotFound,
                "no such entry",
            ),
        ]
    }

    fn run(ctx: &mut Ctx<'_>, p: OpenParams) -> Result<Outcome<Opened>, CmdError> {
        let opener = target(ctx, Some(p.tab))?;
        let popup = opener
            .blocked
            .iter()
            .find(|b| b.id == p.id)
            .ok_or_else(|| CmdError::not_found(format!("no blocked pop-up {}", p.id.0)))?;
        ctx.emit(Event::PopupTaken {
            tab: opener.id,
            id: p.id,
        });
        let id = open_from(ctx, opener, popup.url.clone(), None, true);
        Ok(Outcome::Ready(Opened { id }))
    }
}

// ---- popup.allowSite --------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct AllowParams {
    /// The tab whose site may open pop-ups from now on.
    pub tab: TabId,
}

/// `popup.allowSite {tab}`, UI: **Always allow** (see the module docs). `Unavailable` for a
/// private or a bench tab (R4: `Persistence::Never`) and for a page with no site (`about:`,
/// `file:`).
pub(crate) struct PopupAllowSite;

impl Command for PopupAllowSite {
    const ID: &'static str = "popup.allowSite";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::UI;
    type Params = AllowParams;
    type Output = ();

    fn examples() -> Vec<Example<AllowParams>> {
        vec![Example::ok(
            AllowParams { tab: TabId(1) },
            "let tab 1's site open pop-ups",
        )]
    }

    fn run(ctx: &mut Ctx<'_>, p: AllowParams) -> Result<Outcome<()>, CmdError> {
        let tab = target(ctx, Some(p.tab))?;
        if tab.persistence() == Persistence::Never {
            return Err(CmdError::new(
                ErrorCode::Unavailable,
                "a private or bench tab cannot change the settings",
            ));
        }
        let site = tab
            .url
            .as_ref()
            .and_then(popups::site_of)
            .ok_or_else(|| CmdError::new(ErrorCode::Unavailable, "this page has no site"))?;
        if !ctx.state().settings.popup_sites.contains(&site) {
            ctx.emit(Event::PopupSiteAllowed { site });
        }
        Ok(Outcome::Ready(()))
    }
}
