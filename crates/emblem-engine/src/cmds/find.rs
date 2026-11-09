//! Find on page (F9): `page.find` and `page.findEnd`. The search is the web engine's (a script in
//! the isolated world that walks the page's text and highlights what it finds); the answer is
//! which match is current and how many there are, so the window can say "3 of 17".
//!
//! `page.find` depends on the page, so it is `Pending` like `page.text`: the command registers the
//! reply with one `Wait::Find` and puts a 5 s `Effect::Timer` on the same reply; the first answer
//! wins (`Timeout` when the timer does). A tab that is closed, whose page crashes or navigates, or
//! that becomes an internal page fails the wait at once (`NotFound`, `WebEngine`, `Unavailable`).
//!
//! - **Surfaces.** The window (the find bar) and scripts. Like `page.text`, a script on a real
//!   world cannot search a private tab (`NotFound`, `script_tab`, R4); the window can, and it works
//!   as in any other tab.
//! - **Guards.** A tab with no view (a record, a sleeping or a crashed tab) and an internal page
//!   have no page to search: `Unavailable` at once, nothing sent. The query is at most
//!   `MAX_QUERY_CHARS` (200) characters: `BadParams`, with no word of the query in the message.
//! - **Empty query.** No text (or only control characters) is the same as `page.findEnd`: the
//!   highlights go, the answer is `{index: 0, total: 0, capped: false}` at once, nothing waits.
//! - **R4.** A search is never an event: nothing of the query, the matches or the page's text
//!   reaches the state, the store or a log. The query travels in the effect as a `FindQuery`
//!   (its `Debug` shows nothing) and the answer is three numbers.

use emblem_domain::{FindQuery, FindStatus, FindStep};
use emblem_primitives::{ErrorCode, TabId};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::tab::require_view;
use super::{OneTab, target};
use crate::{
    Access, CmdError, Command, CommandSpec, Ctx, Effect, Example, Kind, Outcome, Surfaces, Wait,
    spec,
};

pub(super) fn all() -> Vec<CommandSpec> {
    vec![spec::<PageFind>(), spec::<PageFindEnd>()]
}

/// How long `page.find` waits for the page before it gives up.
const FIND_TIMEOUT_MS: u64 = 5_000;

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct FindParams {
    pub id: TabId,
    /// What to look for, at most 200 characters; plain text, never a pattern. Empty ends the
    /// search, as `page.findEnd` does.
    pub query: String,
    /// Case counts. Off by default.
    #[serde(default)]
    pub case: bool,
    /// Whole words only. Off by default.
    #[serde(default)]
    pub word: bool,
    /// `start` (the default): a new search, from the top of the viewport; `next` and `prev`: the
    /// match after or before the current one, round the ends.
    #[serde(default)]
    pub step: FindStep,
}

/// `page.find {id, query, case, word, step}`, UI and SCRIPT: searches the page of tab `id`,
/// highlights the matches, scrolls the current one into view and answers
/// `{index, total, capped}` later (see the module docs).
pub(crate) struct PageFind;

impl Command for PageFind {
    const ID: &'static str = "page.find";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::UI.union(Surfaces::SCRIPT);
    type Params = FindParams;
    type Output = FindStatus;

    fn examples() -> Vec<Example<FindParams>> {
        let params = |id, query: &str, step| FindParams {
            id: TabId(id),
            query: query.to_owned(),
            case: false,
            word: false,
            step,
        };
        vec![
            Example::ok(
                params(1, "needle", FindStep::Start),
                "search tab 1 for \"needle\"; answers {index, total, capped} later",
            ),
            Example::ok(
                params(1, "needle", FindStep::Next),
                "go to the next match of the search",
            ),
            Example::err(
                params(1, &"x".repeat(201), FindStep::Start),
                ErrorCode::BadParams,
                "a query is at most 200 characters",
            ),
            Example::err(
                params(2, "needle", FindStep::Start),
                ErrorCode::Unavailable,
                "no view yet",
            ),
            Example::err(
                params(99, "needle", FindStep::Start),
                ErrorCode::NotFound,
                "no such tab",
            ),
        ]
    }

    fn run(ctx: &mut Ctx<'_>, p: FindParams) -> Result<Outcome<FindStatus>, CmdError> {
        // The query first: a bad one says so whatever the tab is, and says nothing of itself.
        let query = FindQuery::parse(&p.query).map_err(|e| CmdError::bad_params(e.to_string()))?;
        let tab = require_view(script_tab(ctx, p.id)?)?;
        let Some(query) = query else {
            // No text: the same as ending the search.
            ctx.effect(Effect::FindEnd { tab: tab.id });
            return Ok(Outcome::Ready(FindStatus::NONE));
        };
        let reply = ctx.pending(Wait::Find(tab.id));
        ctx.effect(Effect::Find {
            tab: tab.id,
            query,
            case: p.case,
            word: p.word,
            step: p.step,
            reply,
        });
        ctx.effect(Effect::Timer {
            after_ms: FIND_TIMEOUT_MS,
            reply,
        });
        Ok(Outcome::Pending(reply))
    }
}

/// `page.findEnd {id}`, UI and SCRIPT: takes the highlights off the page of tab `id` and forgets
/// the search. Answers `null` at once; `Unavailable` for a tab with no view.
pub(crate) struct PageFindEnd;

impl Command for PageFindEnd {
    const ID: &'static str = "page.findEnd";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::UI.union(Surfaces::SCRIPT);
    type Params = OneTab;
    type Output = ();

    fn examples() -> Vec<Example<OneTab>> {
        vec![
            Example::ok(
                OneTab { id: TabId(1) },
                "clear the highlights of the search in tab 1",
            ),
            Example::err(
                OneTab { id: TabId(2) },
                ErrorCode::Unavailable,
                "no view yet",
            ),
            Example::err(OneTab { id: TabId(99) }, ErrorCode::NotFound, "no such tab"),
        ]
    }

    fn run(ctx: &mut Ctx<'_>, p: OneTab) -> Result<Outcome<()>, CmdError> {
        let tab = require_view(script_tab(ctx, p.id)?)?;
        ctx.effect(Effect::FindEnd { tab: tab.id });
        Ok(Outcome::Ready(()))
    }
}

/// The tab `id` names, as the caller may see it: a private tab does not exist for a script outside
/// a test world (R4, `target`).
fn script_tab<'a>(ctx: &Ctx<'a>, id: TabId) -> Result<&'a emblem_domain::Tab, CmdError> {
    target(ctx, Some(id))
}
