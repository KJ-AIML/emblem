//! `tab.*`: one tab. Opening, closing, selecting, moving, pinning, loading, and the internal
//! `tab.webEvent`, through which the web engine's reports become events (R5 crash recovery).
//!
//! Surfaces are `UI | SCRIPT` unless a command says otherwise. A tab that a script opens is a
//! bench tab (`TabOrigin::Bench`: never in the session, R4) and never takes the selection.
//!
//! R4 (ADR-001 F13): on the script surface of a real world a private tab is not there. A command
//! that names it by `id`, or by being selected, says `NotFound` (`target`), and the selection
//! steps go over it (`visible_strip`). `tab.move` counts the visible tabs only, for the tab and for
//! the place it goes to (`TabMove`). The window and test worlds see every tab.
//!
//! **A hint that remains, known and accepted.** Tab ids are sequential (`BrowserState::ids`), and
//! one number is taken for every tab that is opened, private or not. A script on a real world that
//! opens a tab (a bench tab, which it may) and gets id 9 when it last saw 5 can tell that three
//! tabs were opened in between, and so that some of them are not in `window.probe`: it learns
//! *that* private tabs may exist (never their address, title, page or when they close). Hiding that
//! would need ids that are not sequential (random or per-surface), which every test and the bench
//! rely on; it is not done. The window shows every tab, so the person is never misled.
//!
//! **How many tabs a script keeps (NET-2).** A script's `tab.new` makes a live web view with its
//! own web-content process, and nothing else limits how many: so the script surface may keep at
//! most `MAX_SCRIPT_TABS` (64) tabs it opened. The 65th answers `busy` ("a script may keep at most
//! 64 tabs it opened; close one first"). The count is the bench tabs now in the strip (they are
//! the script's: `TabOrigin::Bench`, and a pop-up of one is one too), so closing one frees a place,
//! whoever closes it, and a tab the person opened is never counted. An internal page opens no web
//! view and there is one per page, so it takes no place. A closed bench tab is gone (it is never
//! on the closed list), so `tab.reopen` is no way round the cap. The window is never refused.

use super::spaces::Pick;
use emblem_domain::{
    Event, IconKey, IconLink, InternalPage, Life, Persistence, Png, Tab, TabOrigin, icons,
    strip_click_ids,
};
use emblem_primitives::{DisabledReason, ErrorCode, SiteUrl, SpaceId, TabId};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::dialog;
use super::download;
use super::internal::{open_page, page_of, tab_of};
use super::popup;
use super::window::give_field_the_keyboard;
use super::{
    MaybeTab, NoParams, OneTab, agent_home_space, aside_tab, refuse_private_for_script,
    script_on_real_world, select_and_wake, store_key_for, store_key_in, target, test_world_only,
    visible_strip, wake, wake_effect,
};
use crate::{
    Access, CmdError, Command, CommandSpec, Ctx, Effect, Example, Kind, Outcome, Surface, Surfaces,
    WebEvent, spec,
};

const UI_SCRIPT: Surfaces = Surfaces::UI.union(Surfaces::SCRIPT);

/// The most tabs the script surface may keep open at once (see the module docs).
pub(crate) const MAX_SCRIPT_TABS: usize = 64;

/// Has the script surface a place for one more bench tab with a web view? `busy` when it has
/// `MAX_SCRIPT_TABS` already. Counted from the strips of every space (the shown one and the parked
/// ones: a script that goes from space to space has one cap, not one for each), so there is no
/// counter to keep in step with closes, crashes and restores.
pub(super) fn script_tab_room(ctx: &Ctx<'_>) -> Result<(), CmdError> {
    let kept = ctx
        .state()
        .tabs_everywhere()
        .filter(|t| t.origin == TabOrigin::Bench && t.life != Life::Internal)
        .count();
    if kept >= MAX_SCRIPT_TABS {
        return Err(CmdError::new(
            ErrorCode::Busy,
            format!("a script may keep at most {MAX_SCRIPT_TABS} tabs it opened; close one first"),
        ));
    }
    Ok(())
}

pub(super) fn all() -> Vec<CommandSpec> {
    vec![
        spec::<TabNew>(),
        spec::<TabNewPrivate>(),
        spec::<TabClose>(),
        spec::<TabReopen>(),
        spec::<TabSelect>(),
        spec::<TabSelectIndex>(),
        spec::<TabSelectNext>(),
        spec::<TabSelectPrev>(),
        spec::<TabMove>(),
        spec::<TabPin>(),
        spec::<TabNavigate>(),
        spec::<TabReload>(),
        spec::<TabBack>(),
        spec::<TabForward>(),
        spec::<TabWebEvent>(),
        spec::<TabCrashForTest>(),
        spec::<TabGestureForTest>(),
    ]
}

/// A URL a caller typed or sent, checked (`SiteUrl::parse`: `BadParams` when it is not one, or
/// has a scheme off the allow-list, or is over 2 MiB: `check_address_len`) and without its click IDs
/// (`clean_link`).
pub(crate) fn clean_url(s: &str) -> Result<SiteUrl, CmdError> {
    // The text first: it is never shorter than the address it makes, so a 20 MB paste is refused
    // before it is parsed.
    check_address_len(s.len())?;
    let url = SiteUrl::parse(s).map_err(|e| CmdError::bad_params(format!("url: {e}")))?;
    Ok(strip_click_ids(&url))
}

/// `BadParams` for an address (or the text it is made from) over `MAX_URL_BYTES`, 2 MiB. The web
/// engine cancels a navigation to one without loading it, so an address the engine put on a tab
/// would stay there while the view stayed on its old page: the door is here too, with the same limit.
pub(super) fn check_address_len(len: usize) -> Result<(), CmdError> {
    if len > emblem_primitives::MAX_URL_BYTES {
        return Err(CmdError::bad_params(
            "the address is longer than 2 MiB: it is not loaded",
        ));
    }
    Ok(())
}

/// The answer of the commands that open a tab.
#[derive(Debug, Clone, Copy, Serialize, JsonSchema)]
pub(crate) struct Opened {
    pub id: TabId,
}

/// Opens a tab after the selected one. With an address it gets its web view at once (it is the
/// selected tab, or a `Background` one: R1 lets both hold a view). **Without one it gets none**: a
/// blank tab is `Life::Record` with no address (`Tab::is_blank`), the window draws its new-tab page,
/// and a web view behind that page would be a dead `WKWebView` and content process kept until the
/// idle sleep (P6, lightness). Its first navigation (`navigate_tab`: `tab.navigate`, `field.submit`)
/// makes the view, with the address. A private blank tab is the same, and so is a script's
/// (`tab.new` and then `tab.navigate` works). Its `last_used` is now, so a tab opened in the
/// background does not sleep at the next tick. From the script surface it is a bench tab and is
/// never selected, whatever `background` says.
///
/// An internal page's URL (`emblem://history`, ...) opens no web view: it is `open_page`, which
/// selects the page's tab if there is one (and ignores `private`: an internal page keeps nothing
/// of its own). An `emblem:` URL that is no page is `BadParams`.
pub(super) fn open_tab(
    ctx: &mut Ctx<'_>,
    url: Option<SiteUrl>,
    private: bool,
    background: bool,
) -> Result<Opened, CmdError> {
    open_tab_sharing(ctx, url, private, background, None)
}

/// `open_tab` for a tab that goes on the data store of `share_store_with` (a private copy of a
/// private tab: see `Effect::CreateView`).
pub(super) fn open_tab_sharing(
    ctx: &mut Ctx<'_>,
    url: Option<SiteUrl>,
    private: bool,
    background: bool,
    share_store_with: Option<TabId>,
) -> Result<Opened, CmdError> {
    if let Some(url) = &url {
        check_address_len(url.as_str().len())?;
    }
    if let Some(page) = url.as_ref().map(page_of).transpose()?.flatten() {
        return Ok(Opened {
            id: open_page(ctx, page, background)?,
        });
    }
    let bench = ctx.surface() == Surface::Script;
    if bench {
        script_tab_room(ctx)?;
    }
    let id = ctx.next_tab_id();
    let mut tab = Tab::new(id, ctx.now());
    tab.url = url.clone();
    tab.private = private;
    if bench {
        tab.origin = TabOrigin::Bench;
    }
    // A new tab opens in the current space, so its page is on that space's store.
    let store = store_key_for(ctx.state(), &tab);
    ctx.emit(Event::TabOpened(tab));
    if !(background || bench) {
        ctx.emit(Event::TabSelected { id, at: ctx.now() });
    }
    // A blank tab has nothing to load: no view until it has an address (see above).
    if url.is_some() {
        ctx.effect(Effect::CreateView {
            tab: id,
            url,
            private,
            share_store_with,
            store,
        });
    }
    Ok(Opened { id })
}

// ---- tab.new, tab.newPrivate ------------------------------------------------------------------

/// A blank tab that the window opened (⌘T, the `+`, ⇧⌘N; not one opened behind the current tab) is
/// typed into: the field takes the keyboard, and a folded sidebar, where the field lives, comes out
/// (`give_field_the_keyboard`, which does nothing for a script: a bench tab takes no selection and
/// no keyboard, and the sidebar is the person's). A tab that opens a page is not (the page is the
/// point), and neither is one opened behind.
fn blank_tab_takes_the_field(ctx: &mut Ctx<'_>, blank: bool, background: bool) {
    if blank && !background {
        give_field_the_keyboard(ctx);
    }
}

/// The blank tab a new window starts with (`window.new`), shown, with the keyboard in the address
/// field for the person. A script's is a bench tab.
pub(super) fn open_blank(ctx: &mut Ctx<'_>) -> TabId {
    let id = ctx.next_tab_id();
    let mut tab = Tab::new(id, ctx.now());
    if ctx.surface() == Surface::Script {
        tab.origin = TabOrigin::Bench;
    }
    ctx.emit(Event::TabOpened(tab));
    ctx.emit(Event::TabSelected { id, at: ctx.now() });
    give_field_the_keyboard(ctx);
    id
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, default)]
pub(crate) struct NewParams {
    /// The page to load; a blank tab without one. Click IDs are removed (`clean_link`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// A private tab: nothing of it reaches the disk (R4).
    pub private: bool,
    /// Open without selecting it. Default `false` from the window; a script's tab is always
    /// opened in the background.
    pub background: bool,
}

/// `tab.new {url?, private?, background?}`: a new tab, with its web view when it has an address (a
/// blank one has none until its first navigation: see `open_tab`). A script on a real world
/// cannot open a private one (`refuse_private_for_script`), and may keep at most `MAX_SCRIPT_TABS`
/// tabs it opened (`busy` past that, see the module docs).
pub(crate) struct TabNew;

impl Command for TabNew {
    const ID: &'static str = "tab.new";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = UI_SCRIPT;
    type Params = NewParams;
    type Output = Opened;

    fn examples() -> Vec<Example<NewParams>> {
        vec![
            Example::ok(
                NewParams {
                    url: Some("https://example.com/".to_owned()),
                    ..NewParams::default()
                },
                "open a page in a new tab",
            ),
            Example::ok(NewParams::default(), "a blank tab"),
            Example::ok(
                NewParams {
                    url: Some("https://example.com/".to_owned()),
                    background: true,
                    ..NewParams::default()
                },
                "open behind the current tab",
            ),
            Example::err(
                NewParams {
                    url: Some("javascript:alert(1)".to_owned()),
                    ..NewParams::default()
                },
                ErrorCode::BadParams,
                "a scheme off the allow-list",
            ),
        ]
    }

    fn run(ctx: &mut Ctx<'_>, p: NewParams) -> Result<Outcome<Opened>, CmdError> {
        if p.private {
            refuse_private_for_script(ctx)?;
        }
        let url = p.url.as_deref().map(clean_url).transpose()?;
        if ctx.agent().is_some() {
            return open_for_agent(ctx, url).map(Outcome::Ready);
        }
        let blank = url.is_none();
        let opened = open_tab(ctx, url, p.private, p.background)?;
        blank_tab_takes_the_field(ctx, blank, p.background);
        Ok(Outcome::Ready(opened))
    }
}

/// `tab.new` from an approved agent session (ADR-010 decision 4, MCP 3d-ii): a bench tab in the
/// background, in the session's home space (`agent_home_space`: the Agent Space, or the first space
/// of its scope when the Agent Space is not in it), on that space's store. **It never changes the
/// person's space or selection**: in a space that is not on screen the tab is opened and moved there
/// in one call (`TabOpened`, then `TabMovedToSpace`), and its view is made on that space's store at
/// once. An internal page is never opened for a session (`AGENT_INTERNAL_PAGE`); with no space of
/// its scope left, `AGENT_NO_SPACE`.
fn open_for_agent(ctx: &mut Ctx<'_>, url: Option<SiteUrl>) -> Result<Opened, CmdError> {
    let space = agent_home_space(ctx)
        .ok_or_else(|| CmdError::new(ErrorCode::Unavailable, super::AGENT_NO_SPACE))?;
    if let Some(url) = &url {
        check_address_len(url.as_str().len())?;
        if page_of(url)?.is_some() {
            return Err(CmdError::new(
                ErrorCode::Unavailable,
                super::AGENT_INTERNAL_PAGE,
            ));
        }
    }
    if space.id == ctx.state().spaces.current() {
        return open_tab(ctx, url, false, true);
    }
    script_tab_room(ctx)?;
    let id = ctx.next_tab_id();
    let mut tab = Tab::new(id, ctx.now());
    tab.url = url.clone();
    tab.origin = TabOrigin::Bench;
    let store = store_key_in(ctx.state(), &tab, space);
    ctx.emit(Event::TabOpened(tab));
    ctx.emit(Event::TabMovedToSpace {
        tab: id,
        space: space.id,
    });
    if url.is_some() {
        ctx.effect(Effect::CreateView {
            tab: id,
            url,
            private: false,
            share_store_with: None,
            store,
        });
    }
    Ok(Opened { id })
}

/// `tab.newPrivate {}`: `tab.new {private: true}` (and refused to a script on a real world, as it
/// is).
pub(crate) struct TabNewPrivate;

impl Command for TabNewPrivate {
    const ID: &'static str = "tab.newPrivate";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = UI_SCRIPT;
    type Params = NoParams;
    type Output = Opened;

    fn examples() -> Vec<Example<NoParams>> {
        vec![Example::ok(NoParams {}, "a blank private tab")]
    }

    fn run(ctx: &mut Ctx<'_>, _: NoParams) -> Result<Outcome<Opened>, CmdError> {
        refuse_private_for_script(ctx)?;
        let opened = open_tab(ctx, None, true, false)?;
        blank_tab_takes_the_field(ctx, true, false);
        Ok(Outcome::Ready(opened))
    }
}

// ---- tab.close, tab.reopen --------------------------------------------------------------------

/// `tab.close {id?}`: closes the tab (the selected one by default). Whatever the web engine keeps
/// for it goes: the view, or the saved state of a sleeping page (`DestroyView` without a
/// snapshot), and the dialogs its page waits on (answered with a cancel). A record or a crashed
/// tab has nothing there. When it was the selected tab, the tab whose page opened it is selected
/// if it is still there, else its neighbour (right, else left), and woken (`close_tab`).
///
/// **The last tab, from the window** (⌘W, the × on the last row): the window is never left with no
/// tab, as in Search. The tab goes to the reopen list as any other does, and a blank tab opens in its
/// place, as ⌘T opens one: with no view (a blank tab has none until its first address), and the
/// keyboard in the address field.
/// A last tab that is blank already stays (nothing closes, so a held ⌘W does not fill the reopen
/// list with blanks) and the field gets the keyboard. A script's `tab.close` of the last tab is
/// what it was: the strip is empty (the bench closes every tab that way).
///
/// **A tab the window shows aside** while the `spaces` flag is off (`BrowserState::agent_aside`)
/// closes where it is, in its space, which is not entered. The last tab of the first space, closed
/// that way while the person is in the Agent Space, takes the person back there, to a blank tab:
/// those tabs are the way back, and the window shows no other.
pub(crate) struct TabClose;

impl Command for TabClose {
    const ID: &'static str = "tab.close";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = UI_SCRIPT;
    type Params = MaybeTab;
    type Output = ();

    fn examples() -> Vec<Example<MaybeTab>> {
        vec![
            Example::ok(MaybeTab { id: None }, "close the selected tab"),
            Example::ok(MaybeTab { id: Some(TabId(2)) }, "close tab 2"),
            Example::err(
                MaybeTab {
                    id: Some(TabId(99)),
                },
                ErrorCode::NotFound,
                "no such tab",
            ),
        ]
    }

    fn run(ctx: &mut Ctx<'_>, p: MaybeTab) -> Result<Outcome<()>, CmdError> {
        if let Some((space, tab)) = aside_tab(ctx, p.id) {
            close_tab_events(ctx, tab);
            let last = ctx
                .state()
                .parked
                .get(&space)
                .is_some_and(|s| s.tabs.len() == 1);
            if last && space == SpaceId::FIRST {
                super::spaces::enter_at(ctx, space, Pick::Blank);
            }
            return Ok(Outcome::Ready(()));
        }
        let tab = target(ctx, p.id)?;
        let last_of_the_window = ctx.surface() == Surface::Ui && ctx.state().strip.tabs.len() == 1;
        if last_of_the_window && tab.url.is_none() {
            // Already the blank tab a close would leave: nothing to close.
            give_field_the_keyboard(ctx);
            return Ok(Outcome::Ready(()));
        }
        close_tab(ctx, tab);
        if last_of_the_window {
            open_tab(ctx, None, false, false)?;
            blank_tab_takes_the_field(ctx, true, false);
        }
        Ok(Outcome::Ready(()))
    }
}

/// Closes `tab` (`tab.close`, and a page that closes a tab it opened, `CloseRequested`): what
/// the web engine keeps for it goes (the dialogs its page waits on are answered with a cancel),
/// and when it was selected, the tab whose page opened it (`Tab::opener`; for a reader tab, the
/// tab it was made from) is selected and woken if it is still there (a sign-in pop-up returns to
/// its page, a reader to the page it read), else the strip's neighbour.
pub(super) fn close_tab(ctx: &mut Ctx<'_>, tab: &Tab) {
    let strip = &ctx.state().strip;
    let was_selected = strip.selected == Some(tab.id);
    close_tab_events(ctx, tab);
    if was_selected {
        // The strip picks the neighbour when the event is applied; work it out the same way.
        let mut after = strip.clone();
        after.close(tab.id);
        after.pairs_hold();
        // Split view (#28): the other page of the pair on screen, which is on screen already.
        let partner = ctx
            .state()
            .strip
            .on_screen(ctx.state().settings.flags.split_view)
            .partner
            .and_then(|p| after.get(p));
        // The tab a page opened it, or (a reader) the tab it was made from.
        let from = tab
            .opener
            .or_else(|| ctx.state().readers.of_tab(tab.id).map(|page| page.source));
        let opener = from.and_then(|o| after.get(o));
        if let Some(next) = partner.or(opener).or_else(|| after.selected_tab()) {
            ctx.emit(Event::TabSelected {
                id: next.id,
                at: ctx.now(),
            });
            wake(ctx, None, next);
            super::wake_partner(ctx, &after, next.id, None);
        }
    }
}

/// What closing `tab` takes with it, and nothing about the selection: its dialogs are answered,
/// what it hid for itself is forgotten, `TabClosed`, and its view or kept state is dropped.
/// `close_tab` adds the choice of the next selected tab; `tab.closeOthers` never closes the
/// selected tab, so it has none to choose.
pub(super) fn close_tab_events(ctx: &mut Ctx<'_>, tab: &Tab) {
    dialog::drop_dialogs(ctx, tab);
    // What a private or bench tab hid for itself goes with it (the web engine forgets it too).
    super::curtain::forget_tab(ctx, tab);
    super::vault::on_tab_closed(ctx, tab);
    ctx.emit(Event::TabClosed(tab.id));
    if tab.life.has_view() || tab.life == Life::Sleeping {
        ctx.effect(Effect::DestroyView {
            tab: tab.id,
            snapshot: false,
        });
    }
}

/// `tab.reopen {}`: brings the last closed tab back where it was, selected, with a new view.
/// Off (`Unavailable`) when nothing was closed. Private and bench tabs are never kept for it.
pub(crate) struct TabReopen;

/// `tab.reopen {tab?}`: `tab` names one closed tab of the reopen list (History > Recently Closed,
/// P3e); without it, the last one closed.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReopenParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tab: Option<TabId>,
}

impl Command for TabReopen {
    const ID: &'static str = "tab.reopen";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = UI_SCRIPT;
    type Params = ReopenParams;
    type Output = Opened;

    // No `available` check: with nothing closed, `{}` answers `Unavailable` (`NO_CLOSED_TAB`) from
    // `run`, and `{tab}` answers `NotFound` as for any tab the list does not hold (a Recently
    // Closed row whose tab was reopened by ⇧⌘T meanwhile).
    fn examples() -> Vec<Example<ReopenParams>> {
        vec![
            Example::ok(ReopenParams { tab: None }, "reopen the last closed tab"),
            Example::err(
                ReopenParams {
                    tab: Some(TabId(99)),
                },
                ErrorCode::NotFound,
                "a tab that is not in the reopen list (History > Recently Closed)",
            ),
        ]
    }

    /// `tab` (History > Recently Closed): that entry of the reopen list, wherever it is in it; the
    /// others keep their order. Without it, the last one closed (⇧⌘T). Either way only the
    /// reopened tab is woken (R1).
    fn run(ctx: &mut Ctx<'_>, p: ReopenParams) -> Result<Outcome<Opened>, CmdError> {
        let closed = &ctx.state().strip.closed;
        let closed = match p.tab {
            Some(id) => closed
                .iter()
                .rev()
                .find(|c| c.tab.id == id)
                .ok_or(CmdError::new(ErrorCode::NotFound, NOT_IN_THE_LIST))?,
            None => closed
                .last()
                .ok_or(CmdError::new(NO_CLOSED_TAB.code, NO_CLOSED_TAB.message))?,
        };
        let mut tab = closed.tab.clone();
        let index = closed.index;
        tab.last_used = ctx.now();
        let id = tab.id;
        // `TabOpened` takes the tab off the closed list; `TabMoved` puts it back at its place.
        ctx.emit(Event::TabOpened(tab.clone()));
        ctx.emit(Event::TabMoved { id, to: index });
        select_and_wake(ctx, &tab);
        Ok(Outcome::Ready(Opened { id }))
    }
}

/// `tab.reopen {tab}` for a tab the list does not hold (reopened meanwhile, or forgotten).
const NOT_IN_THE_LIST: &str = "that tab is no longer in the list";

const NO_CLOSED_TAB: DisabledReason = DisabledReason {
    code: ErrorCode::Unavailable,
    message: "no closed tab to reopen",
};

// ---- selection --------------------------------------------------------------------------------

/// `tab.select {id}`: selects the tab and wakes it if it has no view (a record or a crashed page
/// gets a new view, a sleeping one is restored). An agent session may select a tab of a space of
/// its scope that is not on screen: it is selected in its space, which is not entered (MCP 3d-ii).
/// The window may select a tab it shows aside while the `spaces` flag is off (an Agent Space tab
/// after the person's, or one of the person's while in the Agent Space: `BrowserState::agent_aside`):
/// that space is entered with the tab shown, as a switch to it with the flag on would.
pub(crate) struct TabSelect;

impl Command for TabSelect {
    const ID: &'static str = "tab.select";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = UI_SCRIPT;
    type Params = OneTab;
    type Output = ();

    fn examples() -> Vec<Example<OneTab>> {
        vec![
            Example::ok(OneTab { id: TabId(2) }, "select tab 2"),
            Example::err(OneTab { id: TabId(99) }, ErrorCode::NotFound, "no such tab"),
        ]
    }

    fn run(ctx: &mut Ctx<'_>, p: OneTab) -> Result<Outcome<()>, CmdError> {
        if let Some((space, tab)) = aside_tab(ctx, Some(p.id)) {
            super::spaces::enter_at(ctx, space, Pick::Tab(tab.id));
            return Ok(Outcome::Ready(()));
        }
        let tab = target(ctx, Some(p.id))?;
        if ctx.state().strip.get(tab.id).is_none() {
            // A tab of a space that is not on screen, which only an agent session can name (MCP
            // 3d-ii): it becomes that space's selected tab, for when the person goes there. The
            // window's space and selection stay, and the tab is not woken (only what is on screen
            // and `Background` tabs hold a view, R1).
            ctx.emit(Event::TabSelected {
                id: tab.id,
                at: ctx.now(),
            });
            return Ok(Outcome::Ready(()));
        }
        select_and_wake(ctx, tab);
        Ok(Outcome::Ready(()))
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct IndexParams {
    /// The digit on the key: 1 to 8 are the first eight tabs, 9 the last, 0 nothing.
    pub index: u8,
}

/// `tab.selectIndex {index}`: the tab key number `index` stands for (`Strip::tab_for_index`). A
/// script on a real world counts the tabs that are not private only (`visible_strip`): 1 is its
/// first visible tab, 9 its last.
///
/// **Convention:** the window's keymap binds `cmd-1` to `cmd-9` to this command and the app
/// passes the digit itself, so `index` is 1-based: 1 to 8 are the first eight tabs, 9 is the last
/// tab (not the ninth), 0 and a number past the end select nothing (no event, no effect; the
/// answer is `null`). Answers the id of the tab it selected.
pub(crate) struct TabSelectIndex;

impl Command for TabSelectIndex {
    const ID: &'static str = "tab.selectIndex";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = UI_SCRIPT;
    type Params = IndexParams;
    type Output = Option<TabId>;

    fn examples() -> Vec<Example<IndexParams>> {
        vec![
            Example::ok(IndexParams { index: 1 }, "cmd-1: the first tab"),
            Example::ok(IndexParams { index: 9 }, "cmd-9: the last tab"),
            Example::ok(IndexParams { index: 0 }, "0 selects nothing"),
        ]
    }

    fn run(ctx: &mut Ctx<'_>, p: IndexParams) -> Result<Outcome<Option<TabId>>, CmdError> {
        let id = visible_strip(ctx).tab_for_index(p.index);
        Ok(Outcome::Ready(select_found(ctx, id)))
    }
}

/// Selects (and wakes) the tab `id` names, if any; answers it.
fn select_found(ctx: &mut Ctx<'_>, id: Option<TabId>) -> Option<TabId> {
    let tab = id.and_then(|id| ctx.state().strip.get(id))?;
    select_and_wake(ctx, tab);
    Some(tab.id)
}

/// `tab.selectNext {}`: the tab after the selected one, wrapping round. Nothing on an empty
/// strip. A script on a real world steps over private tabs (`visible_strip`).
pub(crate) struct TabSelectNext;

impl Command for TabSelectNext {
    const ID: &'static str = "tab.selectNext";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = UI_SCRIPT;
    type Params = NoParams;
    type Output = Option<TabId>;

    fn examples() -> Vec<Example<NoParams>> {
        vec![Example::ok(NoParams {}, "the next tab")]
    }

    fn run(ctx: &mut Ctx<'_>, _: NoParams) -> Result<Outcome<Option<TabId>>, CmdError> {
        let next = visible_strip(ctx).tab_after_selected();
        Ok(Outcome::Ready(select_found(ctx, next)))
    }
}

/// `tab.selectPrev {}`: the tab before the selected one, wrapping round. Nothing on an empty
/// strip. A script on a real world steps over private tabs (`visible_strip`).
pub(crate) struct TabSelectPrev;

impl Command for TabSelectPrev {
    const ID: &'static str = "tab.selectPrev";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = UI_SCRIPT;
    type Params = NoParams;
    type Output = Option<TabId>;

    fn examples() -> Vec<Example<NoParams>> {
        vec![Example::ok(NoParams {}, "the previous tab")]
    }

    fn run(ctx: &mut Ctx<'_>, _: NoParams) -> Result<Outcome<Option<TabId>>, CmdError> {
        let prev = visible_strip(ctx).tab_before_selected();
        Ok(Outcome::Ready(select_found(ctx, prev)))
    }
}

// ---- order ------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct MoveParams {
    pub id: TabId,
    /// The index it ends at, kept inside the pinned or the unpinned part.
    pub to: usize,
}

/// `tab.move {id, to}`. A script on a real world counts the tabs that are not private only
/// (`visible_strip`), for the tab and for `to`: `to` is an index in the strip the script sees, a
/// private tab is not there to be moved, and the tab lands right before the visible tab that is to
/// follow it (right after the last visible one when it goes to the end), so it never ends up
/// between two tabs the script cannot see. A move that changes nothing the script can see changes
/// nothing (`script_move_target`). The window and test worlds count every tab, as ever.
pub(crate) struct TabMove;

impl Command for TabMove {
    const ID: &'static str = "tab.move";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = UI_SCRIPT;
    type Params = MoveParams;
    type Output = ();

    fn examples() -> Vec<Example<MoveParams>> {
        vec![Example::ok(
            MoveParams {
                id: TabId(1),
                to: 2,
            },
            "move tab 1 to the third place",
        )]
    }

    fn run(ctx: &mut Ctx<'_>, p: MoveParams) -> Result<Outcome<()>, CmdError> {
        let tab = target(ctx, Some(p.id))?;
        let to = if script_on_real_world(ctx) {
            match script_move_target(&ctx.state().strip, &visible_strip(ctx), tab.id, p.to) {
                Some(to) => to,
                None => return Ok(Outcome::Ready(())),
            }
        } else {
            p.to
        };
        ctx.emit(Event::TabMoved { id: tab.id, to });
        Ok(Outcome::Ready(()))
    }
}

/// Where in the whole strip `all` the tab `id` must go (`Event::TabMoved`'s `to`: the index it ends
/// at) for a script on a real world that asked for index `to` of the strip it sees, `visible`. `None`
/// when that changes nothing it could see (the tab is there already, or alone).
///
/// `to` is clamped as `Strip::move_to` clamps it, but among the visible tabs: a pinned tab stays among
/// the visible pins, an unpinned one goes after them. The tab then goes right before the visible tab
/// that is to follow it, or right after the last visible one. Private tabs are only ever used to
/// count positions in `all`, never named.
fn script_move_target(
    all: &emblem_domain::Strip,
    visible: &emblem_domain::Strip,
    id: TabId,
    to: usize,
) -> Option<usize> {
    let from = visible.position(id)?;
    let moving = visible.get(id)?;
    // What the script sees without the tab, and what the whole strip holds without it.
    let rest: Vec<&Tab> = visible.tabs.iter().filter(|t| t.id != id).collect();
    let pins = rest.iter().filter(|t| t.pinned).count();
    let to = if moving.pinned {
        to.min(pins)
    } else {
        to.max(pins).min(rest.len())
    };
    if to == from {
        return None;
    }
    let others: Vec<&Tab> = all.tabs.iter().filter(|t| t.id != id).collect();
    let place_of = |wanted: TabId| others.iter().position(|t| t.id == wanted);
    match rest.get(to) {
        Some(follows) => place_of(follows.id),
        None => rest
            .last()
            .and_then(|last| place_of(last.id))
            .map(|i| i.saturating_add(1)),
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct PinParams {
    pub id: TabId,
    pub pinned: bool,
}

/// `tab.pin {id, pinned}`: a pinned tab goes after the other pins, an unpinned one first among
/// the rest.
pub(crate) struct TabPin;

impl Command for TabPin {
    const ID: &'static str = "tab.pin";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = UI_SCRIPT;
    type Params = PinParams;
    type Output = ();

    fn examples() -> Vec<Example<PinParams>> {
        vec![
            Example::ok(
                PinParams {
                    id: TabId(2),
                    pinned: true,
                },
                "pin tab 2",
            ),
            Example::ok(
                PinParams {
                    id: TabId(2),
                    pinned: false,
                },
                "unpin it",
            ),
        ]
    }

    fn run(ctx: &mut Ctx<'_>, p: PinParams) -> Result<Outcome<()>, CmdError> {
        let tab = target(ctx, Some(p.id))?;
        ctx.emit(Event::TabPinned {
            id: tab.id,
            pinned: p.pinned,
        });
        Ok(Outcome::Ready(()))
    }
}

// ---- loading ----------------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct NavigateParams {
    /// The selected tab when left out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<TabId>,
    pub url: String,
}

/// `tab.navigate {id?, url}`: the URL loses its click IDs first (`clean_link`), then the tab takes
/// it as `navigate_tab` says: a tab with a view loads it; a tab without one loads it now when it is
/// on screen or a script asked, else when it is woken (a sleeping one forgets the page it kept).
pub(crate) struct TabNavigate;

impl Command for TabNavigate {
    const ID: &'static str = "tab.navigate";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = UI_SCRIPT;
    type Params = NavigateParams;
    type Output = ();

    fn examples() -> Vec<Example<NavigateParams>> {
        vec![
            Example::ok(
                NavigateParams {
                    id: None,
                    url: "https://example.com/?gclid=abc".to_owned(),
                },
                "load a page in the selected tab (the click ID is dropped)",
            ),
            Example::ok(
                NavigateParams {
                    id: Some(TabId(2)),
                    url: "https://example.org/".to_owned(),
                },
                "give tab 2 a new page",
            ),
            Example::err(
                NavigateParams {
                    id: None,
                    url: "not a url".to_owned(),
                },
                ErrorCode::BadParams,
                "not a URL",
            ),
        ]
    }

    fn run(ctx: &mut Ctx<'_>, p: NavigateParams) -> Result<Outcome<()>, CmdError> {
        let url = clean_url(&p.url)?;
        let tab = target(ctx, p.id)?;
        navigate_tab(ctx, tab, url)?;
        Ok(Outcome::Ready(()))
    }
}

/// Gives `tab` the page `url` (already checked and clean): `tab.navigate` and `field.submit`.
/// What it does depends on the tab's life:
/// - a view (`Active`, `Background`): `Navigate`;
/// - the selected tab without one: it is woken at once. A sleeping one is restored
///   (`RestoreView`: its back list) and then loads the URL; a record or a crashed one gets a new
///   view at the URL;
/// - a blank tab (`Tab::is_blank`: no address, no view since it was opened), selected or not: its
///   view is made now, at the URL (its first navigation);
/// - any other tab without a view, from a script (`loads_now`, #168): the same. A script never
///   selects a tab, so nothing would wake it, and it asked for the page. The tab becomes
///   `Background` and sleeps again by the normal rule;
/// - any other tab without a view, from the window, only takes the URL, which it loads when it is
///   woken;
/// - a `Sleeping` tab that is off screen has a kept state of the old page, which `RestoreView`
///   would bring back. So the state is forgotten first (`DestroyView {snapshot: false}`) and the
///   tab becomes a `Record` at the new URL, loaded now or by the next wake with a `CreateView`;
/// - an `Internal` tab (an internal page) becomes a `Record` at the URL, with a blank title (the
///   page's own comes when it loads); it gets its view at once when it is on screen or a script
///   asked, else when it is woken.
///
/// An internal page's URL is `show_page_in`: the tab shows the page and gives up whatever it had
/// in the web engine, or the page's own tab is selected if another tab has it. An `emblem:` URL
/// that is no page is `BadParams`. Answers the tab that shows the URL now.
pub(super) fn navigate_tab(ctx: &mut Ctx<'_>, tab: &Tab, url: SiteUrl) -> Result<TabId, CmdError> {
    check_address_len(url.as_str().len())?;
    if let Some(page) = page_of(&url)? {
        return Ok(show_page_in(ctx, tab, page, url));
    }
    // A reader tab goes to a web page: it is an ordinary tab from here on.
    if tab.is_reader() {
        return Ok(leave_reader(ctx, tab, url));
    }
    // What the page waits on is answered now: the new load may never commit.
    dialog::drop_dialogs(ctx, tab);
    super::vault::on_leaving(ctx, tab);
    let on_screen = ctx.state().on_screen(tab.id);
    let now = loads_now(ctx, tab);
    ctx.emit(Event::TabNavigated {
        id: tab.id,
        url: url.clone(),
    });
    if tab.life == Life::Internal {
        ctx.emit(Event::TabLife {
            id: tab.id,
            life: Life::Record,
            surface: None,
        });
        // The page's title ("History") goes with the page; the web page brings its own.
        ctx.emit(Event::TabTitle {
            id: tab.id,
            title: String::new(),
        });
        if now {
            ctx.effect(Effect::CreateView {
                tab: tab.id,
                url: Some(url),
                private: tab.private,
                share_store_with: None,
                store: store_key_for(ctx.state(), tab),
            });
        }
    } else if tab.life.has_view() {
        ctx.effect(Effect::Navigate { tab: tab.id, url });
    } else if on_screen && tab.life == Life::Sleeping {
        // Its kept state first (the back list), then the new page.
        ctx.effect(Effect::RestoreView { tab: tab.id });
        ctx.effect(Effect::Navigate { tab: tab.id, url });
    } else {
        if tab.life == Life::Sleeping {
            ctx.emit(Event::TabLife {
                id: tab.id,
                life: Life::Record,
                surface: None,
            });
            ctx.effect(Effect::DestroyView {
                tab: tab.id,
                snapshot: false,
            });
        }
        // A blank tab is given its view by its first address, on screen or not.
        if now || tab.is_blank() {
            ctx.effect(Effect::CreateView {
                tab: tab.id,
                url: Some(url),
                private: tab.private,
                share_store_with: None,
                store: store_key_for(ctx.state(), tab),
            });
        }
    }
    Ok(tab.id)
}

/// Does a page given to `tab` load now, whether or not the tab has a view? On screen (the selected
/// tab, or its partner in split view, #28), and for a script, whose tab nothing else wakes (#168).
/// Any other tab without a view waits until it is woken (R1).
fn loads_now(ctx: &Ctx<'_>, tab: &Tab) -> bool {
    ctx.state().on_screen(tab.id) || ctx.surface() == Surface::Script
}

/// The reader tab `tab` goes to the web page `url` (`navigate_tab`): it stops being a reader (its
/// URL is no reader address any more, so the state forgets the page it kept), its reading view is
/// destroyed, and the page loads in a view of its own: now (`loads_now`), else when it is woken.
/// Answers the tab.
fn leave_reader(ctx: &mut Ctx<'_>, tab: &Tab, url: SiteUrl) -> TabId {
    let now = loads_now(ctx, tab);
    dialog::drop_dialogs(ctx, tab);
    ctx.emit(Event::TabNavigated {
        id: tab.id,
        url: url.clone(),
    });
    // The article's title goes with the article; the page brings its own.
    ctx.emit(Event::TabTitle {
        id: tab.id,
        title: String::new(),
    });
    ctx.emit(Event::TabLife {
        id: tab.id,
        life: Life::Record,
        surface: None,
    });
    if tab.life.has_view() || tab.life == Life::Sleeping {
        ctx.effect(Effect::DestroyView {
            tab: tab.id,
            snapshot: false,
        });
    }
    if now {
        ctx.effect(Effect::CreateView {
            tab: tab.id,
            url: Some(url),
            private: tab.private,
            share_store_with: None,
            store: store_key_for(ctx.state(), tab),
        });
    }
    tab.id
}

/// `tab` goes to the internal page `page` (at `url`, its URL): `navigate_tab` for a page.
///
/// There is at most one tab per page, so if another tab shows `page` that tab is selected (not
/// for a script, whose calls never take the selection) and `tab` keeps its page. Otherwise `tab`
/// takes the URL and the page's title and becomes `Internal`; what it had in the web engine goes
/// (`DestroyView {snapshot: false}`: a view, or the kept state of a sleeping page), and the
/// engine fails at once whatever waited on its page (`tab.wait`, `page.text`: `Unavailable`).
/// Answers the tab that shows the page.
fn show_page_in(ctx: &mut Ctx<'_>, tab: &Tab, page: InternalPage, url: SiteUrl) -> TabId {
    if let Some(other) = tab_of(ctx, page)
        && other.id != tab.id
    {
        if ctx.surface() != Surface::Script && ctx.state().strip.selected != Some(other.id) {
            select_and_wake(ctx, other);
        }
        return other.id;
    }
    dialog::drop_dialogs(ctx, tab);
    ctx.emit(Event::TabNavigated { id: tab.id, url });
    ctx.emit(Event::TabTitle {
        id: tab.id,
        title: page.title().to_owned(),
    });
    if tab.life != Life::Internal {
        ctx.emit(Event::TabLife {
            id: tab.id,
            life: Life::Internal,
            surface: None,
        });
        if tab.life.has_view() || tab.life == Life::Sleeping {
            ctx.effect(Effect::DestroyView {
                tab: tab.id,
                snapshot: false,
            });
        }
    }
    tab.id
}

/// `tab.reload {id?, fromOrigin?}`: a tab with a view reloads; with `fromOrigin` (Reload Page
/// From Origin, ⌥⌘R) past the caches (`Effect::ReloadFromOrigin`, a load like `Reload`). The
/// selected tab without one is woken (a record or a crashed page gets a new view, so the person
/// can always bring a crashed page back; a sleeping one is restored). Any other tab without a view
/// loads when it is selected, so nothing happens now.
pub(crate) struct TabReload;

/// `{ id?, fromOrigin? }`: the tab (the selected one when left out), and whether to reload past the
/// caches (default `false`).
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(crate) struct ReloadParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<TabId>,
    #[serde(default)]
    pub from_origin: bool,
}

impl Command for TabReload {
    const ID: &'static str = "tab.reload";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = UI_SCRIPT;
    type Params = ReloadParams;
    type Output = ();

    fn examples() -> Vec<Example<ReloadParams>> {
        vec![
            Example::ok(
                ReloadParams {
                    id: None,
                    from_origin: false,
                },
                "reload the selected tab",
            ),
            Example::ok(
                ReloadParams {
                    id: None,
                    from_origin: true,
                },
                "reload the selected tab from its origin, past the caches",
            ),
            Example::err(
                ReloadParams {
                    id: Some(TabId(99)),
                    from_origin: false,
                },
                ErrorCode::NotFound,
                "no such tab",
            ),
        ]
    }

    fn run(ctx: &mut Ctx<'_>, p: ReloadParams) -> Result<Outcome<()>, CmdError> {
        let tab = target(ctx, p.id)?;
        if tab.life.has_view() {
            // A reading view has nothing to reload: its page is static and it refuses every load
            // after the first.
            if !tab.is_reader() {
                dialog::drop_dialogs(ctx, tab);
                ctx.effect(if p.from_origin {
                    Effect::ReloadFromOrigin { tab: tab.id }
                } else {
                    Effect::Reload { tab: tab.id }
                });
            }
        } else if ctx.state().on_screen(tab.id)
            && let Some(effect) = wake_effect(ctx.state(), tab)
        {
            ctx.effect(effect);
        }
        Ok(Outcome::Ready(()))
    }
}

/// `tab` if it has a page loaded (a web view); else `Unavailable`. An internal page never has
/// one: the window draws it, and a script cannot read it.
pub(super) fn require_view(tab: &Tab) -> Result<&Tab, CmdError> {
    if tab.life.has_view() {
        Ok(tab)
    } else if tab.life == Life::Internal {
        Err(CmdError::new(
            ErrorCode::Unavailable,
            format!("tab {} is an internal page: it has no web page", tab.id.0),
        ))
    } else {
        Err(CmdError::new(
            ErrorCode::Unavailable,
            format!("tab {} has no page loaded", tab.id.0),
        ))
    }
}

/// The tab `id` names (or the selected one), which must have a page loaded for history moves.
fn with_view<'a>(ctx: &Ctx<'a>, id: Option<TabId>) -> Result<&'a Tab, CmdError> {
    require_view(target(ctx, id)?)
}

/// `tab.back {id?}`: one step back in the tab's history. `Unavailable` for a tab without a view.
pub(crate) struct TabBack;

impl Command for TabBack {
    const ID: &'static str = "tab.back";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = UI_SCRIPT;
    type Params = MaybeTab;
    type Output = ();

    fn examples() -> Vec<Example<MaybeTab>> {
        vec![Example::ok(
            MaybeTab { id: None },
            "back in the selected tab",
        )]
    }

    fn run(ctx: &mut Ctx<'_>, p: MaybeTab) -> Result<Outcome<()>, CmdError> {
        let tab = with_view(ctx, p.id)?;
        // A reader tab has no history to move in.
        if !tab.is_reader() {
            dialog::drop_dialogs(ctx, tab);
            super::vault::on_leaving(ctx, tab);
            ctx.effect(Effect::Back { tab: tab.id });
        }
        Ok(Outcome::Ready(()))
    }
}

/// `tab.forward {id?}`: one step forward in the tab's history. `Unavailable` for a tab without a
/// view.
pub(crate) struct TabForward;

impl Command for TabForward {
    const ID: &'static str = "tab.forward";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = UI_SCRIPT;
    type Params = MaybeTab;
    type Output = ();

    fn examples() -> Vec<Example<MaybeTab>> {
        vec![Example::ok(
            MaybeTab { id: None },
            "forward in the selected tab",
        )]
    }

    fn run(ctx: &mut Ctx<'_>, p: MaybeTab) -> Result<Outcome<()>, CmdError> {
        let tab = with_view(ctx, p.id)?;
        if !tab.is_reader() {
            dialog::drop_dialogs(ctx, tab);
            super::vault::on_leaving(ctx, tab);
            ctx.effect(Effect::Forward { tab: tab.id });
        }
        Ok(Outcome::Ready(()))
    }
}

// ---- tab.webEvent (internal) ------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct WebEventParams {
    pub event: WebEvent,
}

/// `tab.webEvent {event}`, INTERNAL: `Engine::on_web_event` runs it for every `WebEvent`, after
/// it has resolved the pending replies the event answers (this command resolves none).
///
/// - `Committed {tab, url}`: the tab's URL (`TabNavigated`); the tab is loading (`TabLoading`: a
///   page that navigates itself is a load, if the tab has a view); and the visit (`Visited`, with
///   a blank title: the tab's own title is still the one of the page before, and a blank title
///   keeps the one the page already has). Nothing for the visit of an `about:` page. The history
///   keeps the visit only for a tab that may persist (not private, not bench: R4).
/// - `Title {tab, title}`: the tab's title (`TabTitle`), and the title of the page it is on
///   (`VisitTitled`: sets the title of that page's history entry, never its count or its last
///   visit; not for an `about:` page, or a blank title).
/// - `LoadFinished {tab}`: the tab is not loading any more (`TabLoading`). `tab.wait` answers at
///   once for a tab that has a view and is not loading.
///   A sign-in in flight that committed a new page is checked again (`vault::on_load_finished`).
/// - `ContentCrashed {tab}` (R5: at most one automatic reload per view, never a loop):
///   - the selected tab with a view whose reload is not spent (`Tab::reload_spent`): the bit is
///     set (`TabCrashReloaded`) and the view reloads (`Reload`). Life and surface stay: the tab
///     is still `Active` with its view;
///   - the selected tab whose reload is spent, or a tab off screen with a view: the view goes
///     (`TabLife Crashed {auto_reloaded: <the bit>}`, `DestroyView {snapshot: false}`). `Crashed`
///     means "no view" here and in the web engine; `auto_reloaded` only tells the window which
///     message to show. Selecting it (`lifecycle::on_select`) or `tab.reload` makes a clean
///     view, and a new view clears the bit: only a person's action gives another reload;
///   - a tab without a view (a record, a sleeping or a crashed tab): a late report, nothing
///     changes.
///
///   The load the crash interrupted is over (`TabLoading` false); the reload, if the web engine
///   accepts it, is a new one.
/// - `IconLinks {tab, page, links}` (F1, R2, R4): dropped unless `page` is on the site the tab is
///   on now (a late report). For a tab that is not private, on an `http` or `https` page whose
///   site (`IconKey`) has no icon in the state yet, one `FetchIcon`: the link
///   `icons::pick` chooses from the declared ones and the page's own `/favicon.ico`
///   (`icons::with_fallback`), which are also all the fetch may go to (`declared`). A bench tab
///   fetches too (its icon stays in memory). A site whose icon is in memory but not on disk (a
///   bench tab fetched it) gets `IconStored` from memory when a tab that may persist reports it,
///   with no fetch. Nothing for a private tab, ever.
/// - `IconFetched {key, png}`: with a `png`, `IconStored` for a tab that is on that site now and
///   is not private, one that may persist first, so the icon is written when any tab on the site
///   may write it, and only kept in memory when the only ones are bench tabs (R4). No such tab
///   (they closed, or moved on), or no `png`: nothing.
/// - `Opened {opener, surface, url, gesture, background}`: a page opened a window (`popup::
///   on_opened`, the pop-up ledger, inv #9). Handled first, whatever the opener is now, so a
///   pending view is always adopted or rejected.
/// - `ExternalScheme {tab, url, gesture}`: a link for another app (`popup::on_external`).
/// - `Dialog {tab, id, kind, origin}`: a page asks something, or a site wants a sign-in or has a
///   bad certificate (`dialog::on_dialog`). Handled first too, so every one is answered.
/// - `DownloadStarted`, `DownloadProgress`, `DownloadFinished`, `DownloadFailed`: the downloads
///   list (`download::on_event`). Handled first too, whatever the tab is now.
/// - `CloseRequested {tab}`: the page closed its own window (`window.close()`). A tab a page
///   opened (`Tab::opener`) closes as with `tab.close`; any other tab stays.
/// - `PipChanged {tab, active}`: the tab's floating video came or went (`PipChanged`, which only a
///   tab with a view can float: a late report for one without is ignored). The web engine sends
///   `active: false` when the video leaves picture in picture; that is how a tab stops being kept
///   awake by the sleeper.
/// - `Sound`, `Capturing`, `InUse`, `LiveWork`: what the tab's page is in the middle of
///   (`live_work::on_web_event`).
/// - `EvalResult`, `ScreenshotDone`, `FindResult`, `TimerFired`, `Picked`, `PickEnded`,
///   `PipResult`, `UpdateFeed`, `UpdateStaged`, `UpdateFailed`: nothing (the engine has already
///   resolved the waits they answer; a pick's answer is `curtain.finish`, a picture-in-picture
///   request's `pip.finish`, an update's `update.finish`).
///
/// - A reader tab (`emblem://reader?tab=N`) takes none of its view's reports about its page:
///   `Committed` (the source's address), `Title` and `IconLinks` change nothing (no visit, no
///   icon fetch, the address and the title stay); `LoadFinished` ends its load; `ContentCrashed`
///   rests it as `Crashed` (no automatic reload).
///
/// An event about a tab that is not there changes nothing.
pub(crate) struct TabWebEvent;

impl Command for TabWebEvent {
    const ID: &'static str = "tab.webEvent";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::INTERNAL;
    type Params = WebEventParams;
    type Output = ();

    fn examples() -> Vec<Example<WebEventParams>> {
        vec![
            Example::ok(
                WebEventParams {
                    event: WebEvent::Title {
                        tab: TabId(1),
                        title: "Example".to_owned(),
                    },
                },
                "the page's title changed",
            ),
            Example::ok(
                WebEventParams {
                    event: WebEvent::ContentCrashed { tab: TabId(1) },
                },
                "the selected tab's page crashed: one automatic reload",
            ),
        ]
    }

    fn run(ctx: &mut Ctx<'_>, p: WebEventParams) -> Result<Outcome<()>, CmdError> {
        // Before the internal-tab check below: a pending view must be answered whatever its
        // opener is now (`popup::on_opened` rejects it then).
        if let WebEvent::Opened {
            opener,
            surface,
            url,
            gesture,
            background,
        } = p.event
        {
            popup::on_opened(
                ctx,
                popup::Request {
                    opener,
                    surface,
                    url,
                    gesture,
                    background,
                },
            );
            return Ok(Outcome::Ready(()));
        }
        // Also before it: a page that waits on a dialog must be answered whatever its tab is now
        // (`dialog::on_dialog` answers with a cancel for a tab that cannot show it).
        if let WebEvent::Dialog {
            tab,
            id,
            kind,
            origin,
        } = p.event
        {
            dialog::on_dialog(ctx, tab, id, kind, origin);
            return Ok(Outcome::Ready(()));
        }
        // A download is listed whatever its tab is now (`download::on_event`).
        if download::is_download_event(&p.event) {
            download::on_event(ctx, p.event);
            return Ok(Outcome::Ready(()));
        }
        let state = ctx.state();
        // A page reports from whatever space its tab is in: the one the person is looking at, or a
        // parked one (a title, a load, a crash of a page that is not on screen is about that tab).
        let find = |id: TabId| state.strip_holding(id).and_then(|strip| strip.get(id));
        // An internal tab has no web view; a report about it is a late one from the view it had
        // before it showed the page, and changes nothing.
        if event_tab(&p.event)
            .and_then(find)
            .is_some_and(|t| t.life == Life::Internal)
        {
            return Ok(Outcome::Ready(()));
        }
        // A reader tab's web view reports its page: the source's address, its title, its links.
        // None of that is the tab's (it stays at its reader address, titled with the article, with
        // no visit and no icon), so only what is about the view itself counts.
        if event_tab(&p.event)
            .and_then(find)
            .is_some_and(Tab::is_reader)
        {
            match p.event {
                WebEvent::LoadFinished { tab } => {
                    if find(tab).is_some_and(|t| t.loading) {
                        ctx.emit(Event::TabLoading {
                            id: tab,
                            loading: false,
                        });
                    }
                }
                WebEvent::ContentCrashed { tab } => {
                    if let Some(t) = find(tab) {
                        on_crash(ctx, t, state.on_screen(tab));
                    }
                }
                _ => {}
            }
            return Ok(Outcome::Ready(()));
        }
        match p.event {
            // A web view never shows an internal page, whatever it says.
            WebEvent::Committed { url, .. } if url.is_internal() => {}
            WebEvent::Committed { tab, url } => {
                if let Some(t) = find(tab) {
                    ctx.emit(Event::TabNavigated {
                        id: tab,
                        url: url.clone(),
                    });
                    // The page gets the zoom of its site.
                    super::zoom::on_commit(ctx, t, &url);
                    // A new document: the video that floated was the page before's, and its window
                    // goes with it. (`Committed` is main-frame and cross-document only: a
                    // `#fragment` or `pushState` of the same page never gets here, and a navigation
                    // that was asked for and never commits leaves the old page, and its floating
                    // video, as they were.)
                    // So is what it held.
                    super::live_work::on_commit(ctx, t);
                    // A page that navigates itself (a link, a redirect) is loading, as for a
                    // navigation the person asked for.
                    if t.life.has_view() {
                        ctx.emit(Event::TabLoading {
                            id: tab,
                            loading: true,
                        });
                    }
                    // The history hears of it too, except for an `about:` page. Whether it is kept
                    // is the tab's to say (`Event::persistence`: a private or a bench tab's visit
                    // is neither in the history nor written, R4), so no check here. The title is
                    // blank: the tab's title is still the one of the page before this one, and the
                    // page's own comes later, in `Title`. A blank title keeps the one a page
                    // already has (`History::record`).
                    if !is_about(&url) {
                        ctx.emit(Event::Visited {
                            tab,
                            url,
                            title: String::new(),
                            at: ctx.now(),
                        });
                    }
                    super::vault::on_committed(ctx, tab);
                }
            }
            WebEvent::Title { tab, title } => {
                if let Some(t) = find(tab) {
                    // The title is the one of the page the tab is on now, so it goes on that
                    // page's history entry (not on an `about:` page, which has none).
                    if let Some(page) = &t.url
                        && !is_about(page)
                        && !title.trim().is_empty()
                    {
                        ctx.emit(Event::VisitTitled {
                            tab,
                            url: page.clone(),
                            title: title.clone(),
                        });
                    }
                    ctx.emit(Event::TabTitle { id: tab, title });
                }
            }
            WebEvent::LoadFinished { tab } => {
                // The waits for it were resolved by the engine, before this command.
                if find(tab).is_some_and(|t| t.loading) {
                    ctx.emit(Event::TabLoading {
                        id: tab,
                        loading: false,
                    });
                }
                super::vault::on_load_finished(ctx, tab);
            }
            // The tab keeps the page it had; it remembers why the new one did not come, and the
            // window says so while the tab is selected (`BrowserState::selected_load_failure`). A
            // tab with no view has no load to fail: a late report.
            WebEvent::LoadFailed { tab, url, why } => {
                if find(tab).is_some_and(|t| t.life.has_view()) {
                    let url = url.filter(|u| !u.is_internal());
                    ctx.emit(Event::TabLoadFailed { id: tab, url, why });
                }
            }
            WebEvent::ContentCrashed { tab } => {
                // The page's process is gone, and a picker with it (the engine failed its reply).
                if ctx.state().picks.contains_key(&tab) {
                    ctx.emit(Event::PickEnded { tab });
                }
                if let Some(t) = find(tab) {
                    on_crash(ctx, t, state.on_screen(tab));
                }
            }
            WebEvent::IconLinks { tab, page, links } => {
                if let Some(t) = find(tab) {
                    icon_links(ctx, t, &page, links);
                }
            }
            WebEvent::IconFetched {
                key,
                png: Some(png),
            } => icon_fetched(ctx, key, png),
            WebEvent::IconFetched { png: None, .. }
            | WebEvent::EvalResult { .. }
            | WebEvent::ScreenshotDone { .. }
            | WebEvent::PageSaved { .. }
        | WebEvent::DataCleared { .. }
            | WebEvent::FindResult { .. }
            | WebEvent::Opened { .. }
            | WebEvent::Dialog { .. }
            | WebEvent::DownloadStarted { .. }
            | WebEvent::DownloadProgress { .. }
            | WebEvent::DownloadHeld { .. }
            | WebEvent::DownloadFinished { .. }
            | WebEvent::DownloadFailed { .. }
            | WebEvent::Picked { .. }
            | WebEvent::PickEnded { .. }
            | WebEvent::PipResult { .. }
            | WebEvent::UpdateFeed { .. }
            | WebEvent::UpdateStaged { .. }
            | WebEvent::UpdateFailed { .. }
            // Resolved by `Engine::on_web_event` (the agent session's pending reply).
            | WebEvent::AgentSessionDecided { .. }
            | WebEvent::AgentOriginDecided { .. }
            | WebEvent::AgentConfirmDecided { .. }
            | WebEvent::AgentConfirmProved { .. } => {}
            WebEvent::TimerFired { reply } => {
                super::vault::on_timer(ctx, reply);
                super::live_work::on_timer(ctx, reply);
            }
            // Passwords (P4): the forms script's reports (`vault::on_web_event`).
            ev @ (WebEvent::SignInField { .. }
            | WebEvent::SignInFieldLeft { .. }
            | WebEvent::SignInSent { .. }
            | WebEvent::SignInName { .. }
            | WebEvent::SignInFormsGone { .. }
            | WebEvent::SignInRefused { .. }
            | WebEvent::SignInChecked { .. }) => super::vault::on_web_event(ctx, &ev),
            ref ev @ (WebEvent::PipChanged { tab, .. }
            | WebEvent::Sound { tab, .. }
            | WebEvent::Capturing { tab, .. }
            | WebEvent::InUse { tab, .. }
            | WebEvent::LiveWork { tab, .. }) => {
                if let Some(t) = find(tab) {
                    super::live_work::on_web_event(ctx, t, ev);
                }
            }
            WebEvent::ExternalScheme { tab, url, gesture } => {
                popup::on_external(ctx, tab, url, gesture);
            }
            // Only a tab a page opened may be closed by its page.
            WebEvent::CloseRequested { tab } => {
                if let Some(t) = find(tab).filter(|t| t.opener.is_some()) {
                    close_tab(ctx, t);
                }
            }
            // Handled directly by `Engine::on_web_event` into `AgentDiagCache`.
            WebEvent::AgentConsole { .. } | WebEvent::AgentNetwork { .. } => {}
        }
        Ok(Outcome::Ready(()))
    }
}

/// `IconLinks` of `tab` about `page` (see `TabWebEvent`): at most one `FetchIcon`, or the icon
/// in memory written for a tab that may persist.
fn icon_links(ctx: &mut Ctx<'_>, tab: &Tab, page: &SiteUrl, links: Vec<IconLink>) {
    // R4: a private tab's site is never asked for anything.
    if tab.private {
        return;
    }
    // The report must be about the site the tab is on now: one that comes after the tab moved
    // to another site would put that site's icon under this one, for good.
    let Some(key) = IconKey::of(page) else {
        return;
    };
    if tab.url.as_ref().and_then(IconKey::of).as_ref() != Some(&key) {
        return;
    }
    let state = ctx.state();
    if let Some(png) = state.icons.get(&key) {
        // Known: a bench tab fetched it (memory only). A tab that may persist writes it now,
        // without a fetch.
        if tab.persistence() == Persistence::Always && !state.icons_persisted.contains(&key) {
            ctx.emit(Event::IconStored {
                tab: tab.id,
                key,
                png: png.clone(),
                at: ctx.now(),
            });
        }
        return;
    }
    let links = icons::with_fallback(page, links);
    let Some(url) = icons::pick(&links) else {
        return;
    };
    let declared = links.into_iter().map(|l| l.href).collect();
    ctx.effect(Effect::FetchIcon { key, url, declared });
}

/// `IconFetched` with an icon (see `TabWebEvent`): `IconStored` for a tab whose current site is
/// `key` (a tab that moved to another site since the fetch began is not one).
fn icon_fetched(ctx: &mut Ctx<'_>, key: IconKey, png: Png) {
    let state = ctx.state();
    let on_site =
        |t: &&Tab| !t.private && t.url.as_ref().and_then(IconKey::of).as_ref() == Some(&key);
    // `false` sorts first: a tab that may persist is preferred.
    // A tab of any space: the page may be in one the person is not looking at.
    let Some(tab) = state
        .tabs_everywhere()
        .filter(on_site)
        .min_by_key(|t| t.persistence() != Persistence::Always)
    else {
        return;
    };
    // The same icon again: nothing new, unless it can reach the disk now.
    let persists = tab.persistence() == Persistence::Always;
    if state.icons.get(&key) == Some(&png) && (!persists || state.icons_persisted.contains(&key)) {
        return;
    }
    ctx.emit(Event::IconStored {
        tab: tab.id,
        key,
        png,
        at: ctx.now(),
    });
}

/// The tab a web event is about, if it is about one.
fn event_tab(e: &WebEvent) -> Option<TabId> {
    match e {
        WebEvent::Committed { tab, .. }
        | WebEvent::Title { tab, .. }
        | WebEvent::LoadFinished { tab }
        | WebEvent::ContentCrashed { tab }
        | WebEvent::LoadFailed { tab, .. }
        | WebEvent::IconLinks { tab, .. }
        | WebEvent::ExternalScheme { tab, .. }
        | WebEvent::PipChanged { tab, .. }
        | WebEvent::Sound { tab, .. }
        | WebEvent::Capturing { tab, .. }
        | WebEvent::InUse { tab, .. }
        | WebEvent::LiveWork { tab, .. }
        | WebEvent::CloseRequested { tab }
        | WebEvent::SignInField { tab, .. }
        | WebEvent::SignInFieldLeft { tab }
        | WebEvent::SignInSent { tab, .. }
        | WebEvent::SignInName { tab, .. }
        | WebEvent::SignInFormsGone { tab }
        | WebEvent::SignInRefused { tab }
        | WebEvent::SignInChecked { tab, .. } => Some(*tab),
        // Handled before the internal-tab check: a pending view and a page's dialog must be
        // answered whatever the tab is now.
        WebEvent::Opened { .. }
        | WebEvent::Dialog { .. }
        | WebEvent::DownloadStarted { .. }
        | WebEvent::DownloadProgress { .. }
        | WebEvent::DownloadHeld { .. }
        | WebEvent::DownloadFinished { .. }
        | WebEvent::DownloadFailed { .. }
        | WebEvent::Picked { .. }
        | WebEvent::PickEnded { .. }
        | WebEvent::PipResult { .. }
        | WebEvent::UpdateFeed { .. }
        | WebEvent::UpdateStaged { .. }
        | WebEvent::UpdateFailed { .. }
        | WebEvent::EvalResult { .. }
        | WebEvent::ScreenshotDone { .. }
        | WebEvent::PageSaved { .. }
        | WebEvent::DataCleared { .. }
        | WebEvent::FindResult { .. }
        | WebEvent::TimerFired { .. }
        | WebEvent::AgentSessionDecided { .. }
        | WebEvent::AgentOriginDecided { .. }
        | WebEvent::AgentConfirmDecided { .. }
        | WebEvent::AgentConfirmProved { .. }
        | WebEvent::IconFetched { .. }
        | WebEvent::AgentConsole { .. }
        | WebEvent::AgentNetwork { .. } => None,
    }
}

/// Is `url` an `about:` page (`about:blank`)? They are not in the history.
fn is_about(url: &SiteUrl) -> bool {
    url.as_str().starts_with("about:")
}

/// R5: what a crash of `tab`'s page does (see `TabWebEvent`). `Crashed` always means "no view",
/// in the state and in the web engine, so the view is destroyed whenever the tab becomes
/// `Crashed`; a later wake makes a clean one (`wake_effect`).
/// `on_screen` is whether the tab is on screen (`BrowserState::on_screen`: the selected tab, or its
/// partner in split view): only such a tab gets the one automatic reload.
fn on_crash(ctx: &mut Ctx<'_>, tab: &Tab, on_screen: bool) {
    if !tab.life.has_view() {
        // A record, a sleeping or a crashed tab has no view whose page could crash: a late
        // report.
        return;
    }
    // The page that waited on them is gone (the web engine answered them too).
    dialog::drop_dialogs(ctx, tab);
    if tab.loading {
        // The load the crash interrupted is over. (The reload below, if the web engine accepts
        // it, is a new one; a view that goes takes the bit with it.)
        ctx.emit(Event::TabLoading {
            id: tab.id,
            loading: false,
        });
    }
    // A reading view cannot be reloaded (it refuses every load after its first): it rests as
    // `Crashed`, and the next wake makes a new one from the page the state keeps.
    if on_screen && !tab.reload_spent && !tab.is_reader() {
        // The one automatic reload, on the view it has: the tab stays `Active`, so it goes to
        // the background, sleeps and moves in its history like any other tab.
        ctx.emit(Event::TabCrashReloaded(tab.id));
        ctx.effect(Effect::Reload { tab: tab.id });
        return;
    }
    ctx.emit(Event::TabLife {
        id: tab.id,
        life: Life::Crashed {
            auto_reloaded: tab.reload_spent,
        },
        surface: None,
    });
    ctx.effect(Effect::DestroyView {
        tab: tab.id,
        snapshot: false,
    });
}

// ---- tab.crashForTest (test worlds) -----------------------------------------------------------

/// `tab.crashForTest {id}`, SCRIPT, test worlds only, and only where the web engine can kill a
/// page's process (`kill_for_test`): kills the tab's content process (`KillContentForTest`). The
/// crash comes back as `WebEvent::ContentCrashed`, like a real one. `Unavailable` for a tab
/// without a view.
pub(crate) struct TabCrashForTest;

impl Command for TabCrashForTest {
    const ID: &'static str = "tab.crashForTest";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::SCRIPT;
    type Params = OneTab;
    type Output = ();

    fn available(s: &emblem_domain::BrowserState) -> Result<(), DisabledReason> {
        test_world_only(s.world_is_test)?;
        if s.kill_for_test {
            Ok(())
        } else {
            Err(DisabledReason {
                code: ErrorCode::Unavailable,
                message: "the web engine cannot kill a page's process here",
            })
        }
    }

    fn examples() -> Vec<Example<OneTab>> {
        vec![Example::ok(
            OneTab { id: TabId(1) },
            "crash tab 1's page (test worlds)",
        )]
    }

    fn run(ctx: &mut Ctx<'_>, p: OneTab) -> Result<Outcome<()>, CmdError> {
        let tab = with_view(ctx, Some(p.id))?;
        ctx.effect(Effect::KillContentForTest { tab: tab.id });
        Ok(Outcome::Ready(()))
    }
}

// ---- tab.gestureForTest (test worlds) ---------------------------------------------------------

/// `tab.gestureForTest {id}`, SCRIPT, test worlds only: the web engine records a click on the
/// tab's page now in its pop-up ledger (`GestureForTest`), as if the person had clicked, so a
/// script can check that a pop-up within `popups::GESTURE_WINDOW_MS` of it opens. `Unavailable`
/// for a tab without a view.
pub(crate) struct TabGestureForTest;

impl Command for TabGestureForTest {
    const ID: &'static str = "tab.gestureForTest";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::SCRIPT;
    type Params = OneTab;
    type Output = ();

    fn available(s: &emblem_domain::BrowserState) -> Result<(), DisabledReason> {
        test_world_only(s.world_is_test)
    }

    fn examples() -> Vec<Example<OneTab>> {
        vec![Example::ok(
            OneTab { id: TabId(1) },
            "a click on tab 1's page, now (test worlds)",
        )]
    }

    fn run(ctx: &mut Ctx<'_>, p: OneTab) -> Result<Outcome<()>, CmdError> {
        let tab = with_view(ctx, Some(p.id))?;
        ctx.effect(Effect::GestureForTest { tab: tab.id });
        Ok(Outcome::Ready(()))
    }
}
