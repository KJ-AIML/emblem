//! The internal pages (`emblem://history`, `bookmarks`, `downloads`, `settings`, `hidden`, `passwords`, `welcome`, `reader`): tabs
//! the window draws itself, with `Life::Internal` and never a web view (R1).
//!
//! - `page.open {page}`, UI only: the page's tab, selected, or a new one after the selected tab.
//!   The keymap binds ⌘Y, ⇧⌘J, ⌘, ⌥⌘B and ⌥⌘L to it. `page.open {page: "welcome"}` (the launch
//!   for a new profile, and Emblem > Welcome…) also sets the first-run marker
//!   `Settings::welcome_shown` the first time, when the page opens rather than when it ends, so a
//!   crash cannot show it again. When the window's only tab is an untouched blank one (what
//!   `session.restore` leaves for a new profile), Welcome is shown in that tab rather than next
//!   to it (`welcome_takes`): the first launch has one tab, not an empty one beside the page.
//! - `open_page`: what `page.open` does, and what `tab.new`, `tab.navigate` and `field.submit`
//!   do with a page's URL. There is at most one tab per page: an opener finds the page's tab
//!   before it makes one.
//! - `page_of`: the page a URL is, or `BadParams` for an `emblem:` URL that is no page (a reader
//!   without its tab, a sub-path). A reader address (`emblem://reader?tab=N`) is `Unavailable`: the
//!   reader is a web-view tab that opens from its page (`reader.toggle`), never from an address
//!   (`reader`).
//!
//! A script sees an internal tab (`window.probe`) but not its content: `page.text`,
//! `page.screenshot` and `tab.wait` are `Unavailable` for it (`tab::require_view`).

use emblem_domain::{Event, InternalPage, Life, Tab, TabOrigin};
use emblem_primitives::{ErrorCode, SiteUrl, TabId};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::tab::Opened;
use super::{hidden_from_script, select_and_wake};
use crate::{
    Access, CmdError, Command, CommandSpec, Ctx, Example, Kind, Outcome, Surface, Surfaces, spec,
};

pub(super) fn all() -> Vec<CommandSpec> {
    vec![spec::<PageOpen>()]
}

/// The pages `page.open` opens. The reader is opened from the tab it reads (`reader.toggle`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub(crate) enum PageName {
    History,
    Bookmarks,
    Downloads,
    Settings,
    Hidden,
    Passwords,
    Welcome,
}

impl From<PageName> for InternalPage {
    fn from(p: PageName) -> InternalPage {
        match p {
            PageName::History => InternalPage::History,
            PageName::Bookmarks => InternalPage::Bookmarks,
            PageName::Downloads => InternalPage::Downloads,
            PageName::Settings => InternalPage::Settings,
            PageName::Hidden => InternalPage::Hidden,
            PageName::Passwords => InternalPage::Passwords,
            PageName::Welcome => InternalPage::Welcome,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct OpenPageParams {
    pub page: PageName,
}

/// `page.open {page}`, UI: selects the tab that shows `page`, or opens one after the selected
/// tab and selects it. The tab is `Life::Internal`, titled with the page's name, and gets no web
/// view. Answers the tab's id. For the Welcome page it also sets `welcome_shown` (once), and the
/// window's only tab, when that is an untouched blank one, becomes the page (`welcome_takes`).
pub(crate) struct PageOpen;

impl Command for PageOpen {
    const ID: &'static str = "page.open";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::UI;
    type Params = OpenPageParams;
    type Output = Opened;

    fn examples() -> Vec<Example<OpenPageParams>> {
        vec![
            Example::ok(
                OpenPageParams {
                    page: PageName::History,
                },
                "cmd-y: the history page",
            ),
            Example::ok(
                OpenPageParams {
                    page: PageName::Settings,
                },
                "cmd-,: the settings page",
            ),
        ]
    }

    fn run(ctx: &mut Ctx<'_>, p: OpenPageParams) -> Result<Outcome<Opened>, CmdError> {
        let page = InternalPage::from(p.page);
        let id = match (welcome_takes(ctx, p.page), page.url()) {
            (Some(blank), Some(url)) => super::tab::navigate_tab(ctx, blank, url)?,
            _ => open_page(ctx, page, false)?,
        };
        if p.page == PageName::Welcome && !ctx.state().settings.welcome_shown {
            let mut settings = ctx.state().settings.clone();
            settings.welcome_shown = true;
            ctx.emit(Event::SettingsChanged(settings));
        }
        Ok(Outcome::Ready(Opened { id }))
    }
}

/// The tab the Welcome page is shown in instead of a new one: the window's only tab, when it is
/// selected, blank (`Tab::is_blank`: no address, no view, never navigated), not private and the
/// person's own (not a bench tab). That is the tab `session.restore` leaves for a new profile, so
/// the first launch shows Welcome alone. `None` for any other page, for a script, and whenever
/// there is more than that one tab: nothing the person opened is ever replaced.
fn welcome_takes<'a>(ctx: &Ctx<'a>, page: PageName) -> Option<&'a Tab> {
    if page != PageName::Welcome || ctx.surface() != Surface::Ui {
        return None;
    }
    let strip = &ctx.state().strip;
    match strip.tabs.as_slice() {
        [only]
            if strip.selected == Some(only.id)
                && only.is_blank()
                && !only.private
                && only.origin == TabOrigin::User =>
        {
            Some(only)
        }
        _ => None,
    }
}

/// The page `url` shows: `None` for a web page, the page for an internal one, and `BadParams` for
/// an `emblem:` URL that is no page (`emblem://reader` without its tab, `emblem://history/x`).
pub(super) fn page_of(url: &SiteUrl) -> Result<Option<InternalPage>, CmdError> {
    if !url.is_internal() {
        return Ok(None);
    }
    match InternalPage::from_url(url) {
        // Its page is made by `reader.toggle` and kept for the tab: an address cannot make one, so
        // none is ever empty.
        Some(InternalPage::Reader { .. }) => Err(CmdError::new(
            ErrorCode::Unavailable,
            "reader: a reading page opens from its page (shift-cmd-r), not from an address",
        )),
        Some(page) => Ok(Some(page)),
        None => Err(CmdError::bad_params(format!(
            "url: `{}` is not an internal page",
            url.display_without_credentials()
        ))),
    }
}

/// The tab that shows `page`, as the caller may see it (a script on a real world does not see a
/// private tab, `hidden_from_script`).
pub(super) fn tab_of<'a>(ctx: &Ctx<'a>, page: InternalPage) -> Option<&'a Tab> {
    ctx.state().strip.tabs.iter().find(|t| {
        t.life == Life::Internal
            && t.url.as_ref().and_then(InternalPage::from_url) == Some(page)
            && !hidden_from_script(ctx, t)
    })
}

/// Shows `page`: its tab if there is one, else a new tab after the selected one. Either is
/// selected, unless `background` or the caller is a script (a script's tab never takes the
/// selection, and a tab it opens is a bench tab, as with `tab.new`). Answers the tab's id.
///
/// The tab is `Life::Internal`: no `CreateView`, now or later.
pub(super) fn open_page(
    ctx: &mut Ctx<'_>,
    page: InternalPage,
    background: bool,
) -> Result<TabId, CmdError> {
    let script = ctx.surface() == Surface::Script;
    let select = !(background || script);
    if let Some(tab) = tab_of(ctx, page) {
        if select && ctx.state().strip.selected != Some(tab.id) {
            select_and_wake(ctx, tab);
        }
        return Ok(tab.id);
    }
    let url = page.url().ok_or_else(|| {
        CmdError::new(
            ErrorCode::Internal,
            format!("no URL for the {} page", page.host()),
        )
    })?;
    let id = ctx.next_tab_id();
    let mut tab = Tab::new(id, ctx.now());
    tab.url = Some(url);
    tab.title = page.title().to_owned();
    tab.life = Life::Internal;
    if script {
        tab.origin = TabOrigin::Bench;
    }
    ctx.emit(Event::TabOpened(tab));
    if select {
        ctx.emit(Event::TabSelected { id, at: ctx.now() });
    }
    Ok(id)
}
