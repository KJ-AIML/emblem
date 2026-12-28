//! The history page's commands (F8, P3 Task 6): `history.search`, `history.remove` and
//! `history.clear`, UI only. A script cannot read or erase the history; the one exception is
//! `history.clearForTest`, the bench's `history.clear` in a test world only (`Unavailable`
//! anywhere else).
//!
//! - `history.search {text, tz_offset_min?}` (a query): the pages that match `text` (the address
//!   field's fuzzy scorer, `address::search`; a blank `text` matches every page), at most
//!   `SEARCH_CAP` (200) of them, grouped by day, newest day first and newest page first within a
//!   day. A day is a day on the person's clock: the window says how far ahead of UTC it is
//!   (`tz_offset_min`, default 0). `today` is the day of now on that clock, so the page can say
//!   "Today" and "Yesterday". It reads the state and emits nothing.
//! - `history.remove {key}`: one page leaves the history (`Event::HistoryRemoved`); `NotFound`
//!   for a key the history does not have.
//! - `history.clear {range}`: `hour`, `day` or `all`: every page last visited in that time goes
//!   (`Event::HistoryCleared`). The store deletes the rows and the quarantined records that held
//!   addresses, and compacts the file. Clearing `all` also takes the icons of sites with no page
//!   left and the addresses of the downloads. A load that was still in flight when it was done
//!   does not bring a page back (`BrowserState::cleared_at`).
//!
//! Private and bench tabs have nothing here: their visits are never in the history (R4), and
//! none of these commands is on the script surface (a bench tab is driven from it), but
//! `history.clearForTest` in a test world.
//!
//! The one other door into the history is `field.suggest`, which offers history lines to the
//! window. A script gets none of them on a real world, as it gets no bookmarks and no private tab
//! (`cmds/field.rs`); a test world's script gets them (R9: the bench and the MCP server run
//! there).

use emblem_domain::history::{SEARCH_CAP, day_of};
use emblem_domain::{BrowserState, Event, search};
use emblem_primitives::{DisabledReason, ErrorCode, Millis};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::test_world_only;
use crate::{Access, CmdError, Command, CommandSpec, Ctx, Example, Kind, Outcome, Surfaces, spec};

pub(super) fn all() -> Vec<CommandSpec> {
    vec![
        spec::<HistorySearch>(),
        spec::<HistoryRemove>(),
        spec::<HistoryClear>(),
        spec::<HistoryClearForTest>(),
    ]
}

/// The longest text a search looks at, in characters.
const MAX_QUERY_CHARS: usize = 200;
/// The furthest a time zone is from UTC, in minutes (UTC+14 and UTC-12 are the real ones).
const MAX_TZ_OFFSET_MIN: i32 = 24 * 60;

const HOUR_MS: u64 = 60 * 60 * 1000;
const DAY_MS: u64 = emblem_domain::history::DAY_MS;

// ---- history.search -----------------------------------------------------------------------------

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, default)]
pub(crate) struct SearchParams {
    /// What to look for: a part of an address or of a title. Blank: every page.
    pub text: String,
    /// How many minutes the person's clock is ahead of UTC (negative: behind); days are counted
    /// on it. Default 0.
    pub tz_offset_min: i32,
}

/// One page in the answer.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub(crate) struct HistoryRow {
    /// `History::key`: what `history.remove` takes.
    pub key: String,
    /// The address, without credentials and without a fragment.
    pub url: String,
    pub title: String,
    /// The host, without a leading `www.`.
    pub site: String,
    /// The last visit.
    pub at: Millis,
    /// How many times the page was visited.
    pub count: u32,
}

/// The pages of one day, newest first.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub(crate) struct HistoryDay {
    /// Whole days since 1970-01-01 on the person's clock (`tz_offset_min`).
    pub day: i64,
    pub rows: Vec<HistoryRow>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub(crate) struct SearchAnswer {
    /// The day of now on the person's clock.
    pub today: i64,
    /// How many pages matched; `days` has the best 200 of them.
    pub matched: usize,
    /// Newest day first.
    pub days: Vec<HistoryDay>,
}

/// `history.search {text, tz_offset_min?}`: see the module docs.
pub(crate) struct HistorySearch;

impl Command for HistorySearch {
    const ID: &'static str = "history.search";
    const KIND: Kind = Kind::Query;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::UI;
    type Params = SearchParams;
    type Output = SearchAnswer;

    fn examples() -> Vec<Example<SearchParams>> {
        vec![
            Example::ok(
                SearchParams {
                    text: "hist".to_owned(),
                    tz_offset_min: 0,
                },
                "the pages that match, by day",
            ),
            Example::ok(
                SearchParams {
                    text: String::new(),
                    tz_offset_min: -300,
                },
                "every page (the newest 200), days on a clock 5 hours behind UTC",
            ),
        ]
    }

    fn run(ctx: &mut Ctx<'_>, p: SearchParams) -> Result<Outcome<SearchAnswer>, CmdError> {
        let tz = p.tz_offset_min.clamp(-MAX_TZ_OFFSET_MIN, MAX_TZ_OFFSET_MIN);
        let text: String = p.text.chars().take(MAX_QUERY_CHARS).collect();
        let found = search(&text, &ctx.state().history, ctx.now(), SEARCH_CAP);
        let mut days: Vec<HistoryDay> = Vec::new();
        for (key, entry) in found.pages {
            let day = day_of(entry.last, tz);
            let row = HistoryRow {
                key: key.to_owned(),
                url: entry.url.display_without_credentials(),
                title: entry.title.clone(),
                site: entry
                    .url
                    .host_str()
                    .map(|h| h.strip_prefix("www.").unwrap_or(h).to_owned())
                    .unwrap_or_default(),
                at: entry.last,
                count: entry.count,
            };
            // Newest first, so a day's pages are one run.
            match days.last_mut() {
                Some(d) if d.day == day => d.rows.push(row),
                _ => days.push(HistoryDay {
                    day,
                    rows: vec![row],
                }),
            }
        }
        Ok(Outcome::Ready(SearchAnswer {
            today: day_of(ctx.now(), tz),
            matched: found.matched,
            days,
        }))
    }
}

// ---- history.remove -----------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RemoveParams {
    /// The page's `History::key` (a row of `history.search`).
    pub key: String,
}

/// `history.remove {key}`: the page leaves the history, in memory and on disk. `NotFound` for a
/// key the history does not have.
pub(crate) struct HistoryRemove;

impl Command for HistoryRemove {
    const ID: &'static str = "history.remove";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::UI;
    type Params = RemoveParams;
    type Output = ();

    fn examples() -> Vec<Example<RemoveParams>> {
        vec![
            Example::ok(
                RemoveParams {
                    key: "https://history.example/page".to_owned(),
                },
                "take a page out of the history",
            ),
            Example::err(
                RemoveParams {
                    key: "https://nope.example/".to_owned(),
                },
                ErrorCode::NotFound,
                "not in the history",
            ),
        ]
    }

    fn run(ctx: &mut Ctx<'_>, p: RemoveParams) -> Result<Outcome<()>, CmdError> {
        if !ctx.state().history.entries.contains_key(&p.key) {
            return Err(CmdError::not_found("that page is not in the history"));
        }
        ctx.emit(Event::HistoryRemoved { key: p.key });
        Ok(Outcome::Ready(()))
    }
}

// ---- history.clear ------------------------------------------------------------------------------

/// How far back a clear goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Range {
    /// The last hour.
    Hour,
    /// The last 24 hours.
    Day,
    /// Everything.
    All,
}

impl Range {
    /// When the range begins, counted back from `now`; 0 for everything.
    pub(crate) fn since(self, now: Millis) -> Millis {
        match self {
            Range::Hour => Millis(now.0.saturating_sub(HOUR_MS)),
            Range::Day => Millis(now.0.saturating_sub(DAY_MS)),
            Range::All => Millis(0),
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ClearParams {
    pub range: Range,
}

/// What `history.clear` answers.
#[derive(Debug, Clone, Copy, Serialize, JsonSchema)]
pub(crate) struct Cleared {
    /// How many pages were taken out of the history.
    pub removed: usize,
}

/// `history.clear {range}`: every page last visited in the last hour, the last 24 hours or ever
/// goes (see the module docs). The time is counted back from now (`since` is now minus the span,
/// or 0 for everything).
pub(crate) struct HistoryClear;

impl Command for HistoryClear {
    const ID: &'static str = "history.clear";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::UI;
    type Params = ClearParams;
    type Output = Cleared;

    fn examples() -> Vec<Example<ClearParams>> {
        vec![
            Example::ok(ClearParams { range: Range::Hour }, "forget the last hour"),
            Example::ok(ClearParams { range: Range::All }, "forget everything"),
        ]
    }

    fn run(ctx: &mut Ctx<'_>, p: ClearParams) -> Result<Outcome<Cleared>, CmdError> {
        let now = ctx.now();
        let since = p.range.since(now);
        let removed = ctx
            .state()
            .history
            .entries
            .values()
            .filter(|e| e.last >= since)
            .count();
        ctx.emit(Event::HistoryCleared { since, at: now });
        Ok(Outcome::Ready(Cleared { removed }))
    }
}

// ---- history.clearForTest -----------------------------------------------------------------------

/// `history.clearForTest {range}`, SCRIPT, test worlds only: `history.clear` for a script, so the
/// bench can check that the history is empty after a clear and a reload. It is
/// `HistoryClear::run` itself, not a copy. Anywhere but a test world it is `Unavailable`;
/// `history.clear` stays UI only (the history is the person's).
pub(crate) struct HistoryClearForTest;

impl Command for HistoryClearForTest {
    const ID: &'static str = "history.clearForTest";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::SCRIPT;
    type Params = ClearParams;
    type Output = Cleared;

    fn available(s: &BrowserState) -> Result<(), DisabledReason> {
        test_world_only(s.world_is_test)
    }

    fn examples() -> Vec<Example<ClearParams>> {
        vec![
            Example::ok(
                ClearParams { range: Range::Hour },
                "forget the last hour (test worlds)",
            ),
            Example::ok(
                ClearParams { range: Range::All },
                "forget everything (test worlds)",
            ),
        ]
    }

    fn run(ctx: &mut Ctx<'_>, p: ClearParams) -> Result<Outcome<Cleared>, CmdError> {
        HistoryClear::run(ctx, p)
    }
}
