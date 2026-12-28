//! `field.*`: the address field. `field.focus` puts the keyboard in it, `field.suggest` fills the
//! list under it, `field.submit` acts on what was typed.
//!
//! R2: the field sends nothing over the network. Suggestions come from the history and the open
//! tabs (`rank`), the search text becomes a URL (`interpret`), and the only thing that ever goes
//! out is the page the person asked for, loaded by their own tab.

use emblem_domain::tabs::find_open;
use emblem_domain::{
    BookmarkTree, History, Intent, Tab, interpret, rank, strip_click_ids, with_site_first,
};
use emblem_primitives::{ErrorCode, TabId};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::tab::{check_address_len, navigate_tab, open_tab};
use super::window::give_field_the_keyboard;
use super::{NoParams, hidden_from_script, refuse_private_for_script, visible_strip};
use crate::{
    Access, CmdError, Command, CommandSpec, Ctx, Example, Kind, Outcome, Surface, Surfaces, spec,
};

pub(super) fn all() -> Vec<CommandSpec> {
    vec![
        spec::<FieldFocus>(),
        spec::<FieldSuggest>(),
        spec::<FieldSubmit>(),
    ]
}

const UI_SCRIPT: Surfaces = Surfaces::UI.union(Surfaces::SCRIPT);

// ---- field.focus ------------------------------------------------------------------------------

/// `field.focus {}`, UI only (cmd-L): puts the keyboard focus in the address field (the toolbar's
/// pill; a folded sidebar stays folded, `give_field_the_keyboard`).
pub(crate) struct FieldFocus;

impl Command for FieldFocus {
    const ID: &'static str = "field.focus";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::UI;
    type Params = NoParams;
    type Output = ();

    fn examples() -> Vec<Example<NoParams>> {
        vec![Example::ok(NoParams {}, "cmd-L: focus the address field")]
    }

    fn run(ctx: &mut Ctx<'_>, _: NoParams) -> Result<Outcome<()>, CmdError> {
        give_field_the_keyboard(ctx);
        Ok(Outcome::Ready(()))
    }
}

// ---- field.suggest ----------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SuggestParams {
    /// What has been typed so far.
    pub text: String,
    /// Search Tabs (⌘K, P3e): only the open tabs that match (`tabs::find_open`). Default `false`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub tabs: bool,
}

/// One line under the address field, on the wire (`Suggestion` in `emblem-domain`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(tag = "type", rename_all = "camelCase")]
pub(crate) enum SuggestionLine {
    /// A page from the history. `inline` is true on the first line only, when what was typed is the
    /// start of the host of a site the person has visited or bookmarked: the line is that site's
    /// home page, the field fills in the rest of the host, and Return goes there.
    Url {
        url: String,
        title: String,
        inline: bool,
    },
    /// A page the person bookmarked (its address without credentials).
    Bookmark { url: String, title: String },
    /// A tab that is open: switch to it.
    OpenTab { id: TabId, title: String },
    /// Search for this text.
    Search { query: String },
}

impl From<emblem_domain::Suggestion> for SuggestionLine {
    fn from(s: emblem_domain::Suggestion) -> SuggestionLine {
        match s {
            emblem_domain::Suggestion::Url { url, title, inline } => SuggestionLine::Url {
                url: url.display_without_credentials(),
                title,
                inline,
            },
            emblem_domain::Suggestion::Bookmark { url, title } => SuggestionLine::Bookmark {
                url: url.display_without_credentials(),
                title,
            },
            emblem_domain::Suggestion::OpenTab { id, title } => {
                SuggestionLine::OpenTab { id, title }
            }
            emblem_domain::Suggestion::Search { query } => SuggestionLine::Search { query },
        }
    }
}

/// `field.suggest {text}`, a query on the UI and the script surface: up to 8 lines, best first,
/// with the search line last (`rank`). It reads the history, the bookmarks and the open tabs and
/// emits nothing: no event, no effect, no network (R2). A blank `text` has no suggestions.
///
/// R4: a private tab is offered ("switch to it") to the window, which shows it anyway, and to a
/// script only in a test world, like `window.probe`. Its page is never in the history.
///
/// The site whose host starts with what was typed comes first (`with_site_first`), but not while
/// the selected tab is private: nothing is filled in from the history there.
///
/// **Search Tabs** (`tabs: true`, ⌘K, P3e): only open tabs (`OpenTab` lines), those
/// `tabs::find_open` picks (this space's tabs but the selected one and the blank ones, whose label
/// or pretty address holds the text, the most recently used first), at most `SEARCH_TABS_ROWS`,
/// an empty text giving all of them. No page from the history, no bookmark, no search line, no
/// inline completion. A script on a real world is offered no private tab (`visible_strip`).
///
/// A line names a tab by its label (`Tab::label`: the name the person gave it, else its title).
///
/// The bookmarks and the history are the person's own and no script may read them (the
/// `bookmark.*` and `history.*` commands are UI only, and this is the one other door into the same
/// lists): a script on a real world is offered none of either, as it is offered no private tab.
/// The window always is, and a test world's script is too (R9: the bench and the MCP server run
/// there). A private tab makes no difference to them.
pub(crate) struct FieldSuggest;

/// The most rows Search Tabs shows, typing or not.
const SEARCH_TABS_ROWS: usize = 8;

impl Command for FieldSuggest {
    const ID: &'static str = "field.suggest";
    const KIND: Kind = Kind::Query;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = UI_SCRIPT;
    type Params = SuggestParams;
    type Output = Vec<SuggestionLine>;

    fn examples() -> Vec<Example<SuggestParams>> {
        vec![
            Example::ok(
                SuggestParams {
                    text: "exam".to_owned(),
                    tabs: false,
                },
                "pages, open tabs and a search line",
            ),
            Example::ok(
                SuggestParams {
                    text: String::new(),
                    tabs: false,
                },
                "nothing typed: no suggestions",
            ),
            Example::ok(
                SuggestParams {
                    text: String::new(),
                    tabs: true,
                },
                "Search Tabs: the other open tabs, the most recently used first",
            ),
        ]
    }

    fn run(ctx: &mut Ctx<'_>, p: SuggestParams) -> Result<Outcome<Vec<SuggestionLine>>, CmdError> {
        if p.tabs {
            let strip = visible_strip(ctx);
            let lines = find_open(&strip, &p.text, SEARCH_TABS_ROWS)
                .into_iter()
                .filter_map(|id| strip.get(id))
                .map(|t| SuggestionLine::OpenTab {
                    id: t.id,
                    title: t.label().to_owned(),
                })
                .collect();
            return Ok(Outcome::Ready(lines));
        }
        let st = ctx.state();
        let may_see_private = st.world_is_test || ctx.surface() == Surface::Ui;
        let offered = |t: &&Tab| !t.private || may_see_private;
        // A tab with no page yet (a blank tab) has nothing to match.
        let tabs: Vec<(TabId, &str, String)> = st
            .strip
            .tabs
            .iter()
            .filter(offered)
            .filter_map(|t| {
                let url = t.url.as_ref()?.display_without_credentials();
                Some((t.id, t.label(), url))
            })
            .collect();
        let open: Vec<(TabId, &str, &str)> = tabs
            .iter()
            .map(|(id, title, url)| (*id, *title, url.as_str()))
            .collect();
        let no_bookmarks = BookmarkTree::new();
        let no_history = History::default();
        let (bookmarks, history) = if may_see_private {
            (&st.bookmarks, &st.history)
        } else {
            (&no_bookmarks, &no_history)
        };
        let now = ctx.now();
        let mut lines = rank(&p.text, history, &open, bookmarks, now);
        if !st.strip.selected_tab().is_some_and(|t| t.private) {
            lines = with_site_first(&p.text, lines, history, bookmarks, now);
        }
        let lines = lines.into_iter().map(SuggestionLine::from).collect();
        Ok(Outcome::Ready(lines))
    }
}

// ---- field.submit -----------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SubmitParams {
    /// What was typed: a page or a search.
    pub text: String,
    /// Open it in a new private tab, instead of the selected tab.
    #[serde(default, skip_serializing_if = "is_false")]
    pub private: bool,
}

fn is_false(b: &bool) -> bool {
    !*b
}

/// How `interpret` read what was typed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub(crate) enum SubmitKind {
    /// A page.
    Go,
    /// A search.
    Search,
}

/// The start of `field.submit`'s message for `emblem:` text that is none of Emblem's pages; the
/// page name follows it after `: ` (empty for `emblem://` alone).
pub const NO_SUCH_PAGE: &str = "no such Emblem page";

/// What `field.submit` answers.
#[derive(Debug, Clone, Copy, Serialize, JsonSchema)]
pub(crate) struct Submitted {
    /// The tab that was navigated, or the one that was opened.
    pub id: TabId,
    pub intent: SubmitKind,
}

/// `field.submit {text, private?}`: reads `text` (`interpret`, with the search engine of the
/// settings): a page or a search. Both load in the selected tab (as `tab.navigate` does), or in
/// a new tab when no tab is selected or `private` is true (a new private tab, selected from the
/// window and a bench tab from a script, as `tab.new` does). Click IDs are taken off a page's URL
/// (`clean_link`); a search URL is the engine's own. Nothing typed is `BadParams`. `emblem:` text
/// that is none of Emblem's pages (`emblem://nonsense`, `emblem://`) is `NotFound` with the message
/// `NO_SUCH_PAGE`, `: ` and the name `interpret` made safe to show: nothing is opened, and nothing
/// goes to the search engine (QA F-E).
///
/// R4: for a script on a real world a private selected tab counts as no tab selected (the page
/// opens in a bench tab, and the private tab is not touched), and `private: true` is
/// `Unavailable` ("private tabs are not scriptable here"). A test world and the window have no
/// such rule.
pub(crate) struct FieldSubmit;

impl Command for FieldSubmit {
    const ID: &'static str = "field.submit";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = UI_SCRIPT;
    type Params = SubmitParams;
    type Output = Submitted;

    fn examples() -> Vec<Example<SubmitParams>> {
        vec![
            Example::ok(
                SubmitParams {
                    text: "example.com/?gclid=abc".to_owned(),
                    private: false,
                },
                "a page, in the selected tab (the click ID is dropped)",
            ),
            Example::ok(
                SubmitParams {
                    text: "rust lifetimes".to_owned(),
                    private: false,
                },
                "a search with the settings' engine",
            ),
            Example::ok(
                SubmitParams {
                    text: "example.com".to_owned(),
                    private: true,
                },
                "a page in a new private tab",
            ),
            Example::err(
                SubmitParams {
                    text: "   ".to_owned(),
                    private: false,
                },
                ErrorCode::BadParams,
                "nothing typed",
            ),
            Example::err(
                SubmitParams {
                    text: "emblem://nonsense".to_owned(),
                    private: false,
                },
                ErrorCode::NotFound,
                "no Emblem page of that name: nothing is opened or searched for",
            ),
        ]
    }

    fn run(ctx: &mut Ctx<'_>, p: SubmitParams) -> Result<Outcome<Submitted>, CmdError> {
        let st = ctx.state();
        // R4: a script on a real world has no private tabs to type into: it cannot open one, and
        // a private selected tab is not there for it (the page opens in a bench tab instead).
        if p.private {
            refuse_private_for_script(ctx)?;
        }
        // What is typed is never shorter than the address it makes: a 20 MB paste is refused before it
        // is read (the address is checked again where the tab is given it).
        check_address_len(p.text.len())?;
        let (url, intent) = match interpret(&p.text, st.settings.search_engine) {
            Intent::Go(url) => (strip_click_ids(&url), SubmitKind::Go),
            Intent::Search { url, .. } => (url, SubmitKind::Search),
            Intent::UnknownPage { name } => {
                return Err(CmdError::new(
                    ErrorCode::NotFound,
                    format!("{NO_SUCH_PAGE}: {name}"),
                ));
            }
            Intent::Empty => return Err(CmdError::bad_params("nothing was typed")),
        };
        let selected = st
            .strip
            .selected_tab()
            .filter(|t| !hidden_from_script(ctx, t));
        let id = match selected {
            Some(tab) if !p.private => navigate_tab(ctx, tab, url)?,
            _ => open_tab(ctx, Some(url), p.private, false)?.id,
        };
        Ok(Outcome::Ready(Submitted { id, intent }))
    }
}
