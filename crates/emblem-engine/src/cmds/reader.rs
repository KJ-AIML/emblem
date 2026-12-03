//! Reading mode (F9, inv #13): `reader.toggle` (⇧⌘R) and its two halves.
//!
//! The article is taken out of the page's HTML by `emblem_domain::reader` (pure); this file is the
//! engine's part: ask the page for its HTML, open or close a reader tab, and keep the tab's page.
//!
//! - **`reader.toggle {id?}`, UI.** On a reader tab it closes it and selects the tab it was made
//!   from (when that is still there; else the strip's neighbour, as any close does). On a page that
//!   already has a reader open it selects that reader (one per page: a second toggle opens no
//!   second tab). Otherwise it asks the page for its HTML (`Effect::Eval` in the isolated world,
//!   which caps the page: a page of more than `MAX_HTML_CHARS` characters, or `MAX_NODES` elements,
//!   or an address of more than `MAX_HREF_CHARS`, answers `!too-large` instead of its text) and answers `Pending` with a 5 s timer on the same
//!   reply, as `page.find` does. Nothing is asked of a tab that has no article to give:
//!   `Unavailable` for an internal page, a blank tab, an address that is not `http(s)`, and a tab
//!   with no page loaded (no view).
//! - **`reader.finish`, INTERNAL.** The engine runs it when the page answers (`Wait::Reader`): its
//!   answer is the toggle's. A reply that is out of date is dropped (`NotFound`: the tab is not
//!   there, or was given another page since the toggle, `Tab::navs`, or lost its view). A page with
//!   no article, too large, or not a web page is `Unavailable` (the window says "Reading mode is not
//!   available on this page"; a timeout and a page error say it too).
//!   The answer is not taken on trust: a text over `MAX_TEXT_BYTES` or an address over
//!   `MAX_HREF_CHARS` is `Unavailable` before either is parsed (the script caps both too), and the
//!   extraction is given `EXTRACT_MS` (250 ms) by the engine's `Stopwatch` (`Ctx::budget`): past
//!   it the parse, the walk and the scoring stop and what was read is used. On success the reader tab
//!   opens right after the page's tab and is selected (a script's call never takes the selection),
//!   as a web view (`Effect::CreateReaderView`).
//! - **`reader.toggleForTest {id?}`, SCRIPT, test worlds only.** `reader.toggle` for the bench: the
//!   same code, refused outside a test world, never selecting.
//!
//! **The reader tab is a web-view tab, not an internal page** (`Life::Internal` is for the pages
//! the window draws). Its URL is `emblem://reader?tab=N` (`N` the tab that was read); its title is
//! the article's; its private-ness and origin are its source's, so a private page's reader is
//! private (R4: nothing of it is written, and the reading page is in memory only). The web engine's
//! reports about its page (the source's address, title and icon links) change nothing of the tab:
//! no history visit, no icon fetch. Its page is kept in `BrowserState::readers`: the tab sleeps
//! (its view is destroyed) and wakes (a new view from the kept page) under R1, and a crash
//! rests it as `Crashed` with no automatic reload (a reading view refuses every navigation, a
//! reload included). Reload, back and forward do nothing in it, a navigation to a web page makes it
//! an ordinary tab, and an address `emblem://reader?tab=N` typed anywhere is refused (`page_of`):
//! a reader opens from its page, never from an address. It is not in the session and not in the
//! closed-tab list.

use emblem_domain::reader::{self, MAX_HTML_CHARS, MAX_NODES, ReaderTheme};
use emblem_domain::{BrowserState, Event, InternalPage, Tab};
use emblem_primitives::{DisabledReason, ErrorCode, SiteUrl, TabId};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::tab::close_tab;
use super::{MaybeTab, select_and_wake, target, test_world_only};
use crate::{
    Access, CmdError, Command, CommandSpec, Ctx, Effect, Example, Kind, Outcome, Surface, Surfaces,
    Wait, spec,
};

pub(super) fn all() -> Vec<CommandSpec> {
    vec![
        spec::<ReaderToggle>(),
        spec::<ReaderToggleForTest>(),
        spec::<ReaderFinish>(),
    ]
}

/// How long `reader.toggle` waits for the page before it gives up.
const TOGGLE_TIMEOUT_MS: u64 = 5_000;

/// Why `reader.toggle` is off when the web engine cannot run reading mode in an isolated world
/// (`BrowserState::reader_missing`, parity `G-13`/`B-03`). Exported so the notice bar can recognise
/// this refusal and word it for the OS.
pub const NO_READER_MESSAGE: &str = "reading mode is not available on this platform yet";

const NO_READER: DisabledReason = DisabledReason {
    code: ErrorCode::Unavailable,
    message: NO_READER_MESSAGE,
};

/// What the page answers instead of its text when it is too large to read.
const TOO_LARGE: &str = "!too-large";

/// The longest page address the script sends, in characters (`SiteUrl`s are read from it): a page
/// can `pushState` a megabyte of address, and it would travel as the first line of the answer.
const MAX_HREF_CHARS: usize = 2_048;

/// The most the script's answer can be: the address, a line break and `MAX_HTML_CHARS` characters
/// of HTML, at four bytes a character. A longer text is refused before anything is read from it.
const MAX_TEXT_BYTES: usize = MAX_HREF_CHARS + 1 + 4 * MAX_HTML_CHARS;

/// The most UTF-16 units the script answers (the address, a line break and the HTML, each at its
/// cap): the web engine copies no more (`Effect::Eval::max_units`).
const MAX_ANSWER_UNITS: usize = MAX_HREF_CHARS + 1 + MAX_HTML_CHARS;

/// How long the extraction of a page may take (`Ctx::budget`): the parse, the walk and the
/// scoring stop then, and what was read is used.
const EXTRACT_MS: u64 = 250;

/// The answer of the toggle: the tab that shows what was asked for. A reader opened or selected:
/// the reader tab. A reader closed: the tab it was made from, when that is still there (`null`
/// when it is not).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub(crate) struct Toggled {
    pub id: Option<TabId>,
}

/// What `reader.toggle` runs in the page's isolated world: the page's address, a line break and the
/// page's HTML (`document.documentElement.outerHTML`), or `!too-large` when the address is longer
/// than `MAX_HREF_CHARS`, or the page has more than `MAX_NODES` elements or more than
/// `MAX_HTML_CHARS` characters (nothing of it is copied across then), or `!empty` when there is no
/// document. (Public so the web engine's window test can run the very script.)
pub fn page_script() -> String {
    format!(
        "(function () {{ \
         if (!document.documentElement) {{ return \"!empty\"; }} \
         if (location.href.length > {MAX_HREF_CHARS}) {{ return \"{TOO_LARGE}\"; }} \
         if (document.getElementsByTagName(\"*\").length > {MAX_NODES}) {{ return \"{TOO_LARGE}\"; }} \
         var h = document.documentElement.outerHTML; \
         if (h.length > {MAX_HTML_CHARS}) {{ return \"{TOO_LARGE}\"; }} \
         return location.href + \"\\n\" + h; \
         }})()"
    )
}

fn unavailable(why: &str) -> CmdError {
    CmdError::new(ErrorCode::Unavailable, why)
}

/// `url` without its fragment: a page's address for "is it the same page".
fn page_key(url: &SiteUrl) -> &str {
    url.as_str().split('#').next().unwrap_or_default()
}

/// May `tab` be read at all? Not an internal page (the window draws it), not a blank tab or an
/// address that is not `http(s)`, not a tab with no page loaded.
fn readable(tab: &Tab) -> Result<(), CmdError> {
    if tab.life == emblem_domain::Life::Internal {
        return Err(unavailable("an internal page has no article"));
    }
    match tab.url.as_ref().map(SiteUrl::scheme) {
        Some("http" | "https") => {}
        Some(_) => return Err(unavailable("only a web page has an article")),
        None => return Err(unavailable("a blank tab has no article")),
    }
    if !tab.life.has_view() {
        return Err(unavailable("the page is not loaded"));
    }
    Ok(())
}

/// The toggle (see the module docs). `select`: the reader tab takes the selection.
fn toggle(ctx: &mut Ctx<'_>, id: Option<TabId>) -> Result<Outcome<Toggled>, CmdError> {
    let tab = target(ctx, id)?;
    if tab.is_reader() {
        let source = ctx
            .state()
            .readers
            .of_tab(tab.id)
            .map(|page| page.source)
            .filter(|source| ctx.state().strip.get(*source).is_some());
        close_tab(ctx, tab);
        return Ok(Outcome::Ready(Toggled { id: source }));
    }
    readable(tab)?;
    let select = ctx.surface() != Surface::Script;
    if let Some(shown) = show_open_reader(ctx, tab, tab.url.as_ref(), select) {
        return Ok(Outcome::Ready(Toggled { id: Some(shown) }));
    }
    let reply = ctx.pending(Wait::Reader {
        tab: tab.id,
        navs: tab.navs,
        select,
    });
    ctx.effect(Effect::Eval {
        tab: tab.id,
        script: page_script(),
        reply,
        max_units: MAX_ANSWER_UNITS,
    });
    ctx.effect(Effect::Timer {
        after_ms: TOGGLE_TIMEOUT_MS,
        reply,
    });
    Ok(Outcome::Pending(reply))
}

/// When `source` already has a reader open for the page at `url`, selects it (`select`) and answers
/// its tab. A reader of another page of the same tab (it moved on) is not one.
fn show_open_reader(
    ctx: &mut Ctx<'_>,
    source: &Tab,
    url: Option<&SiteUrl>,
    select: bool,
) -> Option<TabId> {
    let page = ctx.state().readers.of_source(source.id)?;
    let reader = ctx.state().strip.get(page.tab)?;
    if url.map(page_key) != Some(page_key(&page.url)) {
        return None;
    }
    if select && ctx.state().strip.selected != Some(reader.id) {
        select_and_wake(ctx, reader);
    }
    Some(reader.id)
}

/// `reader.toggle {id?}`, UI: reading mode on the tab (the selected one when `id` is left out): its
/// reader tab is closed, or selected, or opened once the page has given its HTML (see the module
/// docs). Answers `{id}` of the tab that is shown; `Pending` while the page is asked.
pub(crate) struct ReaderToggle;

fn toggle_examples() -> Vec<Example<MaybeTab>> {
    vec![
        Example::ok(
            MaybeTab { id: None },
            "shift-cmd-r: read the selected page; answers later with the reader tab",
        ),
        Example::err(
            MaybeTab { id: Some(TabId(2)) },
            ErrorCode::Unavailable,
            "a tab with no page loaded has no article",
        ),
        Example::err(
            MaybeTab {
                id: Some(TabId(99)),
            },
            ErrorCode::NotFound,
            "no such tab",
        ),
    ]
}

impl Command for ReaderToggle {
    const ID: &'static str = "reader.toggle";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::UI;
    type Params = MaybeTab;
    type Output = Toggled;

    fn available(s: &BrowserState) -> Result<(), DisabledReason> {
        if s.reader_missing {
            return Err(NO_READER);
        }
        Ok(())
    }

    fn examples() -> Vec<Example<MaybeTab>> {
        toggle_examples()
    }

    fn run(ctx: &mut Ctx<'_>, p: MaybeTab) -> Result<Outcome<Toggled>, CmdError> {
        toggle(ctx, p.id)
    }
}

/// `reader.toggleForTest {id?}`, SCRIPT, test worlds only: `reader.toggle` for the bench. The same
/// code runs, so what it proves is what the window gets; as for every script call, the reader tab
/// does not take the selection.
pub(crate) struct ReaderToggleForTest;

impl Command for ReaderToggleForTest {
    const ID: &'static str = "reader.toggleForTest";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::SCRIPT;
    type Params = MaybeTab;
    type Output = Toggled;

    fn available(s: &BrowserState) -> Result<(), DisabledReason> {
        test_world_only(s.world_is_test)?;
        if s.reader_missing {
            return Err(NO_READER);
        }
        Ok(())
    }

    fn examples() -> Vec<Example<MaybeTab>> {
        toggle_examples()
    }

    fn run(ctx: &mut Ctx<'_>, p: MaybeTab) -> Result<Outcome<Toggled>, CmdError> {
        toggle(ctx, p.id)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct FinishParams {
    /// The tab that was asked.
    pub tab: TabId,
    /// `Tab::navs` of it when it was asked.
    pub navs: u32,
    /// The reader tab takes the selection.
    pub select: bool,
    /// What the page answered: its address, a line break, its HTML; or `!too-large`.
    pub text: String,
}

/// An article for the examples.
const EXAMPLE_PAGE: &str = "https://site-1.example/\n<html><body><article><h1>An example</h1>\
    <p>The first paragraph of the example article is long enough to be counted as prose.</p>\
    <p>The second paragraph of the example article is long enough to be counted as prose too.</p>\
    <p>The third paragraph of the example article is also long enough to count as prose.</p>\
    </article></body></html>";

/// `reader.finish {tab, navs, select, text}`, INTERNAL: what the engine runs when the page answers
/// `reader.toggle` (see the module docs). Answers `{id}` of the reader tab it opened.
pub(crate) struct ReaderFinish;

impl Command for ReaderFinish {
    const ID: &'static str = "reader.finish";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::INTERNAL;
    type Params = FinishParams;
    type Output = Toggled;

    fn examples() -> Vec<Example<FinishParams>> {
        let params = |tab, text: &str| FinishParams {
            tab: TabId(tab),
            navs: 0,
            select: true,
            text: text.to_owned(),
        };
        vec![
            Example::ok(
                params(1, EXAMPLE_PAGE),
                "the page answered with an article: its reader tab opens",
            ),
            Example::err(
                params(1, TOO_LARGE),
                ErrorCode::Unavailable,
                "the page was too large to read",
            ),
            Example::err(
                params(99, EXAMPLE_PAGE),
                ErrorCode::NotFound,
                "the tab is gone: a stale answer is dropped",
            ),
        ]
    }

    fn run(ctx: &mut Ctx<'_>, p: FinishParams) -> Result<Outcome<Toggled>, CmdError> {
        let source = ctx
            .state()
            .strip
            .get(p.tab)
            .ok_or_else(|| CmdError::not_found("the tab is gone"))?;
        // A reader is not read again, and a page that moved on, or lost its view, is not the page
        // that was asked: the answer is dropped.
        if source.is_reader() {
            return Err(unavailable("a reading page is not read again"));
        }
        if source.navs != p.navs || !source.life.has_view() {
            return Err(CmdError::not_found("the page changed since it was asked"));
        }
        if p.text.starts_with('!') {
            return Err(unavailable("the page is too large, or empty"));
        }
        // The script caps what it sends; this is the engine not taking its word for it (a text
        // that is too long, an address that is, are refused before either is read).
        if p.text.len() > MAX_TEXT_BYTES {
            return Err(unavailable("the page's text is too long"));
        }
        let (href, html) = p
            .text
            .split_once('\n')
            .ok_or_else(|| unavailable("the page gave no HTML"))?;
        if href.len() > MAX_HREF_CHARS {
            return Err(unavailable("the page's address is too long"));
        }
        // The page's address, without any user name or password it was opened with: it is the
        // reading view's base, and nothing of a sign-in belongs there.
        let base = SiteUrl::parse(href.trim())
            .ok()
            .filter(|u| matches!(u.scheme(), "http" | "https"))
            .and_then(|u| SiteUrl::parse(&u.display_without_credentials()).ok())
            .ok_or_else(|| unavailable("the page's address is not a web address"))?;
        // The time the reading may take: the engine's stopwatch, or none (the caps still hold).
        let budget = ctx.budget(EXTRACT_MS);
        let article = reader::extract(html, &base, budget.as_ref())
            .ok_or_else(|| unavailable("the page has no article"))?;
        let page = reader::render(&article, ReaderTheme::Auto);
        let id = open_reader(ctx, source, &base, &article.title, page, p.select)?;
        Ok(Outcome::Ready(Toggled { id: Some(id) }))
    }
}

/// Opens the reader tab of `source`'s page `base` (a tab right after `source`, a web view of
/// `page`) and answers its id. If the page already has its reader (two toggles were in flight) that
/// one is shown; a reader of the page `source` was on before is closed and replaced, so there is one
/// reader per tab.
fn open_reader(
    ctx: &mut Ctx<'_>,
    source: &Tab,
    base: &SiteUrl,
    title: &str,
    page: String,
    select: bool,
) -> Result<TabId, CmdError> {
    if let Some(shown) = show_open_reader(ctx, source, Some(base), select) {
        return Ok(shown);
    }
    let url = InternalPage::Reader { tab: source.id }
        .url()
        .ok_or_else(|| CmdError::new(ErrorCode::Internal, "no URL for the reader page"))?;
    // The strip as it will be once the reader of the earlier page is closed, to place the new tab.
    let mut strip = ctx.state().strip.clone();
    let earlier = ctx
        .state()
        .readers
        .of_source(source.id)
        .and_then(|p| ctx.state().strip.get(p.tab));
    if let Some(old) = earlier {
        let was_selected = ctx.state().strip.selected == Some(old.id);
        close_tab(ctx, old);
        strip.close(old.id);
        // Closing a selected reader selects its page (`close_tab`): the new tab goes after that.
        if was_selected {
            strip.select(source.id);
        }
    }
    let id = ctx.next_tab_id();
    let mut tab = Tab::new(id, ctx.now());
    tab.url = Some(url);
    tab.title = title.to_owned();
    tab.private = source.private;
    tab.origin = source.origin;
    ctx.emit(Event::TabOpened(tab));
    // `TabOpened` puts it after the selected tab; it belongs right after the page it reads.
    if let Some(at) = strip.position(source.id)
        && strip.selected != Some(source.id)
    {
        ctx.emit(Event::TabMoved { id, to: at + 1 });
    }
    ctx.emit(Event::ReaderOpened {
        source: source.id,
        tab: id,
        url: base.clone(),
        html: page.clone(),
    });
    if select {
        ctx.emit(Event::TabSelected { id, at: ctx.now() });
    }
    ctx.effect(Effect::CreateReaderView {
        tab: id,
        source: base.clone(),
        html: page,
    });
    Ok(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_page_script_is_one_line_with_every_cap_in_it() {
        let script = page_script();
        // A line continuation in the source, not a line break in the script, and no backslash but
        // the one in the script's own `"\n"`.
        assert!(!script.contains('\n'));
        let backslashes: Vec<char> = script
            .char_indices()
            .filter(|(_, c)| *c == '\\')
            .filter_map(|(i, _)| script[i + 1..].chars().next())
            .collect();
        assert_eq!(backslashes, ['n']);
        for want in [
            "document.documentElement.outerHTML",
            "location.href.length > 2048",
            "getElementsByTagName(\"*\").length > 200000",
            "h.length > 2000000",
            "return \"!too-large\"",
            "return location.href + \"\\n\" + h",
        ] {
            assert!(script.contains(want), "{want}: {script}");
        }
        // Three answers are markers, and none of them can be an address.
        assert_eq!(script.matches("!too-large").count(), 3);
        assert!(!SiteUrl::parse(TOO_LARGE).is_ok_and(|u| u.scheme() == "http"));
    }

    #[test]
    fn what_the_script_can_send_fits_in_the_text_cap() {
        // An address of the longest length, a line break, and a page of the most characters at
        // four bytes each.
        assert_eq!(MAX_TEXT_BYTES, 2_048 + 1 + 8_000_000);
    }
}
