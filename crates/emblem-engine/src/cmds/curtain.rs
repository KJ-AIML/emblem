//! Hide anything (the Curtain, F7, inv #12): `curtain.pick` (⇧⌘H), `curtain.list` (⇧⌘U),
//! `curtain.remove`, and the engine's own `curtain.finish` and `curtain.sync`.
//!
//! The rules and their grammar are `emblem_domain::curtain` (pure); this file is the engine's part:
//! start the picker in the page, take what it answers, and tell the web engine what to hide.
//!
//! - **`curtain.pick {id?}`, UI.** Starts an element picker in the isolated world of the tab (the
//!   selected one when `id` is left out) with `Effect::StartPick`, and answers `Pending` with a
//!   60 s timer on the same reply (`PICK_TIMEOUT_MS`, `Wait::Pick`): the reply is the pick. It is
//!   `Unavailable` (nothing is started) for an internal page, a reader tab, a blank tab, an address
//!   that is not `http(s)`, a host with no name (an IPv6 page), a tab with no view, and for a site
//!   that already has all the hidden items it can keep (200 rules, or 1,000 sites), and everywhere
//!   when the web engine cannot hide by sheet (`BrowserState::sheets_missing`). One pick per
//!   tab: ⇧⌘H during a pick **cancels** it (the old reply answers `cancelled`, the picker is taken
//!   out of the page, and this call answers `cancelled` too). The pick lives in
//!   `BrowserState::picks`, with the host and `Tab::navs` the page had.
//! - **`curtain.finish {tab, token, result}`, INTERNAL.** The engine runs it when the page answers
//!   or the timer fires (`Wait::Pick`): its answer is the reply's. The answer is applied only if
//!   the pick is still the tab's (`token`), the tab is still there with its view, still on the host
//!   it had and still on the same page (`Tab::navs`): a stale answer is dropped (`NotFound`). The
//!   selector is checked against the grammar again and both it and the label against their caps
//!   before anything is copied or parsed (a page-sized string never reaches the grammar); the label
//!   is cleaned to one plain line. A duplicate, a full site, or a selector that is not in the
//!   grammar is refused with a sentence for the notice and nothing changes. Esc and the timeout end
//!   the pick with no word (`cancelled`, `timedOut`); an element that cannot be named is
//!   `Unavailable`, "cannot be hidden". Whatever the answer, the pick is over (the engine ends it).
//! - **`curtain.list {}`, UI.** Opens or selects the tab of `emblem://hidden` (the page the window
//!   draws), at most one.
//! - **`curtain.remove {host, index, selector}`, UI.** Takes the rule at `index` of `host` off its
//!   list. It carries the **selector** so a stale index (the list moved after another removal,
//!   from another window or tab) is a no-op with a notice (`NotFound`, "already gone"), never a
//!   different rule removed. The last rule of a host takes its row. Open tabs on the host are
//!   updated live.
//! - **`curtain.sync {}`, INTERNAL.** At the start of a run, one `Effect::SetHidden` for each host
//!   with rules, so the web engine can put the sheet on a page before its first paint
//!   (`session.restore` loads the first pages right after it).
//! - **`curtain.hideForTest {id?, selector, label?}`, SCRIPT, test worlds only.** What the picker's
//!   answer does, without the picker (a script cannot send a real click): the same code runs, so a
//!   bench tab's rule stays in the tab and a normal tab's is written.
//!
//! **R4.** A rule made in a private or bench tab is never written: it lives in that tab's runtime
//! state (`BrowserState::curtain_tabs`), is told to the web engine for that tab only
//! (`SetHidden {tab: Some}`), is not on `emblem://hidden`, and goes with the tab (`forget_tab`).
//! A private tab still gets the person's own rules for its host (they are their settings).
//!
//! **R6.** Nothing here starts by itself and there is no switch: the only way in is ⇧⌘H.
//!
//! **Idle.** No timer runs unless a pick is pending, and the picker's listeners exist in the page
//! only while it runs.

use emblem_domain::curtain::{
    self, AddError, Curtain, HiddenRule, MAX_LABEL_CHARS, MAX_SELECTOR_CHARS, PendingPick,
};
use emblem_domain::{BrowserState, Event, InternalPage, Persistence, Tab};
use emblem_primitives::{DisabledReason, ErrorCode, ReplyId, TabId};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::internal::open_page;
use super::tab::Opened;
use super::{MaybeTab, NoParams, target, test_world_only};
use crate::{
    Access, CmdError, Command, CommandSpec, Ctx, Effect, Example, Kind, Outcome, Surfaces, Wait,
    spec,
};

pub(super) fn all() -> Vec<CommandSpec> {
    vec![
        spec::<CurtainPick>(),
        spec::<CurtainFinish>(),
        spec::<CurtainList>(),
        spec::<CurtainRemove>(),
        spec::<CurtainSync>(),
        spec::<CurtainHideForTest>(),
    ]
}

/// Why `curtain.pick` is off when the web engine cannot hide by sheet (`BrowserState::sheets_missing`).
/// Exported so the window's notice bar can recognise this capability refusal and word it for the OS
/// (`os_copy::current().curtain_unavailable`, parity `B-01`).
pub const NO_SHEETS_MESSAGE: &str = "this version of macOS cannot hide parts of a page";

/// Why `curtain.pick` is off when the web engine cannot hide by sheet.
const NO_SHEETS: DisabledReason = DisabledReason {
    code: ErrorCode::Unavailable,
    message: NO_SHEETS_MESSAGE,
};

/// How long a pick waits for a click: a minute. The timer exists only while a pick is pending.
pub(crate) const PICK_TIMEOUT_MS: u64 = 60_000;

/// The most bytes of label the engine takes from a page: the picker sends at most 80 characters,
/// so this is far more than it needs and far less than a page can make. Longer is refused before it
/// is cleaned.
pub(crate) const MAX_LABEL_BYTES: usize = 8 * MAX_LABEL_CHARS * 4;

/// How a pick ended, as the answer of `curtain.pick` and `curtain.hideForTest`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub(crate) enum PickOutcome {
    /// An element is hidden now.
    Hidden,
    /// Esc, or ⇧⌘H again.
    Cancelled,
    /// A minute went by with no click.
    TimedOut,
}

/// The answer: how the pick ended, and the label of what was hidden.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub(crate) struct PickAnswer {
    pub outcome: PickOutcome,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

impl PickAnswer {
    fn of(outcome: PickOutcome) -> PickAnswer {
        PickAnswer {
            outcome,
            label: None,
        }
    }
}

fn unavailable(why: &str) -> CmdError {
    CmdError::new(ErrorCode::Unavailable, why)
}

/// `AddError` as the refusal of a command: a sentence for the notice, never the selector.
fn refused(e: AddError) -> CmdError {
    match e {
        AddError::Duplicate | AddError::BadSelector(_) => CmdError::bad_params(e.text()),
        AddError::BadHost | AddError::HostFull | AddError::TooManyHosts => unavailable(e.text()),
    }
}

/// Is there a page of `tab` a rule can be made for: its host. (Internal pages, readers, blank
/// tabs, addresses that are not `http(s)` and hosts with no name have none.)
fn hideable(tab: &Tab) -> Result<String, CmdError> {
    if tab.life == emblem_domain::Life::Internal {
        return Err(unavailable("an internal page has nothing to hide"));
    }
    if tab.is_reader() {
        return Err(unavailable("a reading page has nothing to hide"));
    }
    match tab.url.as_ref() {
        None => Err(unavailable("a blank tab has nothing to hide")),
        Some(url) if !matches!(url.scheme(), "http" | "https") => {
            Err(unavailable("only a web page has things to hide"))
        }
        Some(url) => curtain::host_of(url)
            .ok_or_else(|| unavailable("this page's site has no name to keep hidden items under")),
    }
}

/// Does a rule from `tab` go to the person's own list (a normal tab), or stay with the tab (a
/// private or bench tab, R4)?
fn is_persistent(tab: &Tab) -> bool {
    tab.persistence() == Persistence::Always
}

/// Would a rule with `selector` be accepted for `tab` on `host`? Checks the lists a rule from this
/// tab would join: the person's (for a normal tab: caps and duplicates) or, for a private or bench
/// tab, the person's (duplicates only: they are already hidden) and the tab's own (caps).
fn check_add(state: &BrowserState, tab: &Tab, host: &str, selector: &str) -> Result<(), AddError> {
    if is_persistent(tab) {
        return state.curtain.check_add(host, selector);
    }
    if state
        .curtain
        .rules(host)
        .iter()
        .any(|r| r.selector == selector)
    {
        // Validate first, so a bad selector is called what it is.
        curtain::validate_selector(selector).map_err(AddError::BadSelector)?;
        return Err(AddError::Duplicate);
    }
    match state.curtain_tabs.get(&tab.id) {
        Some(own) => own.check_add(host, selector),
        None => Curtain::default().check_add(host, selector),
    }
}

/// Adds the rule: `HiddenAdded` for `tab`'s host and the `SetHidden` that carries it to the web
/// engine (the person's sheet for the host, or the tab's own). The shared half of what the picker's
/// answer and `curtain.hideForTest` do.
fn add_rule(
    ctx: &mut Ctx<'_>,
    tab: &Tab,
    host: &str,
    selector: &str,
    label: &str,
) -> Result<PickAnswer, CmdError> {
    // The caps first, on the bytes as they are: nothing of a longer string is read.
    if selector.len() > MAX_SELECTOR_CHARS {
        return Err(CmdError::bad_params(curtain::SelectorError::TooLong.text()));
    }
    if label.len() > MAX_LABEL_BYTES {
        return Err(CmdError::bad_params("that label is too long"));
    }
    let state = ctx.state();
    check_add(state, tab, host, selector).map_err(refused)?;
    let rule = HiddenRule {
        selector: selector.to_owned(),
        label: curtain::clean_label(label),
        at: ctx.now(),
    };
    let kept = rule.label.clone();
    // The sheet the web engine gets: what the host has now, and this rule.
    let (scope, mut rules) = if is_persistent(tab) {
        (None, state.curtain.rules(host).to_vec())
    } else {
        (
            Some(tab.id),
            state
                .curtain_tabs
                .get(&tab.id)
                .map(|own| own.rules(host).to_vec())
                .unwrap_or_default(),
        )
    };
    rules.push(rule.clone());
    ctx.emit(Event::HiddenAdded {
        tab: tab.id,
        host: host.to_owned(),
        rule,
    });
    ctx.effect(Effect::SetHidden {
        tab: scope,
        host: host.to_owned(),
        css: curtain::css_of(&rules),
    });
    Ok(PickAnswer {
        outcome: PickOutcome::Hidden,
        label: Some(kept),
    })
}

/// A tab with runtime rules is closing: the web engine forgets them (`SetHidden` with no sheet, for
/// each host). Called by `close_tab`.
pub(super) fn forget_tab(ctx: &mut Ctx<'_>, tab: &Tab) {
    let Some(own) = ctx.state().curtain_tabs.get(&tab.id) else {
        return;
    };
    let hosts: Vec<String> = own.hosts().map(|(host, _)| host.to_owned()).collect();
    for host in hosts {
        ctx.effect(Effect::SetHidden {
            tab: Some(tab.id),
            host,
            css: String::new(),
        });
    }
}

// ---- curtain.pick -----------------------------------------------------------------------------

/// `curtain.pick {id?}`, UI (⇧⌘H): see the module docs.
pub(crate) struct CurtainPick;

impl Command for CurtainPick {
    const ID: &'static str = "curtain.pick";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::UI;
    type Params = MaybeTab;
    type Output = PickAnswer;

    /// Off when the web engine cannot hide by sheet (`Capabilities::host_style_sheets`, copied into
    /// `BrowserState::sheets_missing` by the app): a pick would end with "Hidden." and nothing hidden.
    fn available(s: &BrowserState) -> Result<(), DisabledReason> {
        if s.sheets_missing {
            Err(NO_SHEETS)
        } else {
            Ok(())
        }
    }

    fn examples() -> Vec<Example<MaybeTab>> {
        vec![
            Example::ok(
                MaybeTab { id: None },
                "shift-cmd-h: pick an element of the selected page to hide; answers later (or at \
                 once with `cancelled` when a pick was on)",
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

    fn run(ctx: &mut Ctx<'_>, p: MaybeTab) -> Result<Outcome<PickAnswer>, CmdError> {
        let tab = target(ctx, p.id)?;
        // Again while picking: cancel. The earlier reply is answered `cancelled` by the engine
        // when it applies `PickEnded` (it still waits on the tab's pick).
        if ctx.state().picks.contains_key(&tab.id) {
            ctx.emit(Event::PickEnded { tab: tab.id });
            ctx.effect(Effect::EndPick { tab: tab.id });
            return Ok(Outcome::Ready(PickAnswer::of(PickOutcome::Cancelled)));
        }
        let host = hideable(tab)?;
        if !tab.life.has_view() {
            return Err(unavailable("the page is not loaded"));
        }
        // Nothing is started for a site that could take no more: the person hears it now, not
        // after choosing. (A selector no real rule has, so only the caps can refuse it.)
        if let Err(e @ (AddError::HostFull | AddError::TooManyHosts)) =
            check_add(ctx.state(), tab, &host, "#emblem-pick-probe")
        {
            return Err(refused(e));
        }
        let token = ctx.pending(Wait::Pick(tab.id));
        ctx.emit(Event::PickBegan {
            tab: tab.id,
            pick: PendingPick {
                token,
                host,
                navs: tab.navs,
            },
        });
        ctx.effect(Effect::StartPick { tab: tab.id, token });
        ctx.effect(Effect::Timer {
            after_ms: PICK_TIMEOUT_MS,
            reply: token,
        });
        Ok(Outcome::Pending(token))
    }
}

// ---- curtain.finish ---------------------------------------------------------------------------

/// What the page (or the timer) said about a pick.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub(crate) enum PickResult {
    /// The person clicked an element: its selector and label, text from the page.
    Chosen { selector: String, label: String },
    /// Esc.
    Cancelled,
    /// An element the picker could not name.
    NoSelector,
    /// The picker could not start or its answer was unusable.
    Failed,
    /// The 60 s timer.
    TimedOut,
    /// The answer was longer than the caps allow: refused unread.
    TooLarge,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct FinishParams {
    pub tab: TabId,
    pub token: ReplyId,
    pub result: PickResult,
}

/// `curtain.finish {tab, token, result}`, INTERNAL: what the engine runs when the page or the
/// timer answers a pick (see the module docs). Answers like `curtain.pick`.
pub(crate) struct CurtainFinish;

impl Command for CurtainFinish {
    const ID: &'static str = "curtain.finish";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::INTERNAL;
    type Params = FinishParams;
    type Output = PickAnswer;

    fn examples() -> Vec<Example<FinishParams>> {
        vec![
            Example::ok(
                FinishParams {
                    tab: TabId(1),
                    token: ReplyId(1),
                    result: PickResult::Chosen {
                        selector: "#newsletter".to_owned(),
                        label: "div Sign up".to_owned(),
                    },
                },
                "the person clicked an element: the rule is made",
            ),
            Example::err(
                FinishParams {
                    tab: TabId(99),
                    token: ReplyId(1),
                    result: PickResult::Cancelled,
                },
                ErrorCode::NotFound,
                "the pick is gone (the page moved on, the tab closed): a stale answer is dropped",
            ),
        ]
    }

    fn run(ctx: &mut Ctx<'_>, p: FinishParams) -> Result<Outcome<PickAnswer>, CmdError> {
        let state = ctx.state();
        let pick = state
            .picks
            .get(&p.tab)
            .filter(|pick| pick.token == p.token)
            .ok_or_else(|| CmdError::not_found("that pick is over"))?;
        let tab = state
            .strip
            .get(p.tab)
            .ok_or_else(|| CmdError::not_found("the tab is gone"))?;
        match p.result {
            PickResult::Cancelled => {
                ctx.emit(Event::PickEnded { tab: p.tab });
                Ok(Outcome::Ready(PickAnswer::of(PickOutcome::Cancelled)))
            }
            PickResult::TimedOut => {
                ctx.emit(Event::PickEnded { tab: p.tab });
                // The page still has its picker.
                ctx.effect(Effect::EndPick { tab: p.tab });
                Ok(Outcome::Ready(PickAnswer::of(PickOutcome::TimedOut)))
            }
            // The pick is over for each of these too: the engine ends it after the answer.
            PickResult::NoSelector => Err(unavailable(
                "that part of the page cannot be hidden: Emblem has no safe way to name it",
            )),
            PickResult::Failed => Err(CmdError::new(
                ErrorCode::WebEngine,
                "the picker could not run in this page",
            )),
            PickResult::TooLarge => Err(CmdError::bad_params("that answer is too long")),
            PickResult::Chosen { selector, label } => {
                // The page it was chosen on must still be the page: the same tab with its view,
                // the same host, the same navigation.
                let host = tab.url.as_ref().and_then(curtain::host_of);
                if tab.navs != pick.navs
                    || !tab.life.has_view()
                    || host.as_deref() != Some(pick.host.as_str())
                {
                    return Err(CmdError::not_found("the page changed since the pick began"));
                }
                let answer = add_rule(ctx, tab, &pick.host, &selector, &label)?;
                ctx.emit(Event::PickEnded { tab: p.tab });
                Ok(Outcome::Ready(answer))
            }
        }
    }
}

// ---- curtain.list -----------------------------------------------------------------------------

/// `curtain.list {}`, UI (⇧⌘U): selects the tab of `emblem://hidden`, or opens one after the
/// selected tab. Answers the tab's id.
pub(crate) struct CurtainList;

impl Command for CurtainList {
    const ID: &'static str = "curtain.list";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::UI;
    type Params = NoParams;
    type Output = Opened;

    fn examples() -> Vec<Example<NoParams>> {
        vec![Example::ok(
            NoParams {},
            "shift-cmd-u: the page that lists what was hidden",
        )]
    }

    fn run(ctx: &mut Ctx<'_>, _: NoParams) -> Result<Outcome<Opened>, CmdError> {
        let id = open_page(ctx, InternalPage::Hidden, false)?;
        Ok(Outcome::Ready(Opened { id }))
    }
}

// ---- curtain.remove ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RemoveParams {
    /// The site (`curtain::host_of`).
    pub host: String,
    /// Where the rule was on the person's screen.
    pub index: usize,
    /// What it hides: checked against the list, so a list that moved removes nothing.
    pub selector: String,
}

/// `curtain.remove {host, index, selector}`, UI: takes the rule off (see the module docs).
pub(crate) struct CurtainRemove;

impl Command for CurtainRemove {
    const ID: &'static str = "curtain.remove";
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
                    index: 0,
                    selector: "#newsletter".to_owned(),
                },
                "the Remove button of a row of emblem://hidden",
            ),
            Example::err(
                RemoveParams {
                    host: "nothing.example".to_owned(),
                    index: 0,
                    selector: "#a".to_owned(),
                },
                ErrorCode::NotFound,
                "a site with nothing hidden, or a list that moved: nothing is removed",
            ),
        ]
    }

    fn run(ctx: &mut Ctx<'_>, p: RemoveParams) -> Result<Outcome<NoParams>, CmdError> {
        // The caps first: a long string is refused unread.
        if p.selector.len() > MAX_SELECTOR_CHARS {
            return Err(CmdError::bad_params("selector: too long"));
        }
        if !curtain::valid_host(&p.host) {
            return Err(CmdError::bad_params("host: not a site"));
        }
        let rules = ctx.state().curtain.rules(&p.host);
        if rules.get(p.index).map(|r| r.selector.as_str()) != Some(p.selector.as_str()) {
            return Err(CmdError::not_found("that item is already gone"));
        }
        let rest: Vec<HiddenRule> = rules
            .iter()
            .enumerate()
            .filter(|(at, _)| *at != p.index)
            .map(|(_, r)| r.clone())
            .collect();
        ctx.emit(Event::HiddenRemoved {
            host: p.host.clone(),
            selector: p.selector,
        });
        // Every open tab on the host drops it now; a tab's own rules stay with the tab.
        ctx.effect(Effect::SetHidden {
            tab: None,
            host: p.host,
            css: curtain::css_of(&rest),
        });
        Ok(Outcome::Ready(NoParams {}))
    }
}

// ---- curtain.sync -----------------------------------------------------------------------------

/// `curtain.sync {}`, INTERNAL: tells the web engine every host's sheet (see the module docs).
pub(crate) struct CurtainSync;

impl Command for CurtainSync {
    const ID: &'static str = "curtain.sync";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::INTERNAL;
    type Params = NoParams;
    type Output = NoParams;

    fn examples() -> Vec<Example<NoParams>> {
        vec![Example::ok(
            NoParams {},
            "at start: one SetHidden for each site with hidden items (none for a new profile)",
        )]
    }

    fn run(ctx: &mut Ctx<'_>, _: NoParams) -> Result<Outcome<NoParams>, CmdError> {
        let sheets: Vec<(String, String)> = ctx
            .state()
            .curtain
            .hosts()
            .map(|(host, rules)| (host.to_owned(), curtain::css_of(rules)))
            .filter(|(_, css)| !css.is_empty())
            .collect();
        for (host, css) in sheets {
            ctx.effect(Effect::SetHidden {
                tab: None,
                host,
                css,
            });
        }
        Ok(Outcome::Ready(NoParams {}))
    }
}

// ---- curtain.hideForTest ----------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct HideParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<TabId>,
    pub selector: String,
    #[serde(default)]
    pub label: String,
}

/// `curtain.hideForTest {id?, selector, label?}`, SCRIPT, test worlds only: the picker's answer
/// without the picker (see the module docs).
pub(crate) struct CurtainHideForTest;

impl Command for CurtainHideForTest {
    const ID: &'static str = "curtain.hideForTest";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::SCRIPT;
    type Params = HideParams;
    type Output = PickAnswer;

    /// Test worlds only, and, as `curtain.pick`, off when the web engine cannot hide by sheet
    /// (Task 13 carry-over: it would answer "hidden" and hide nothing).
    fn available(s: &BrowserState) -> Result<(), DisabledReason> {
        test_world_only(s.world_is_test)?;
        if s.sheets_missing {
            return Err(NO_SHEETS);
        }
        Ok(())
    }

    fn examples() -> Vec<Example<HideParams>> {
        vec![
            Example::ok(
                HideParams {
                    id: None,
                    selector: "#newsletter".to_owned(),
                    label: "div Sign up".to_owned(),
                },
                "hide an element of the selected page, as if it had been picked (test worlds)",
            ),
            Example::err(
                HideParams {
                    id: Some(TabId(99)),
                    selector: "#a".to_owned(),
                    label: String::new(),
                },
                ErrorCode::NotFound,
                "no such tab",
            ),
        ]
    }

    fn run(ctx: &mut Ctx<'_>, p: HideParams) -> Result<Outcome<PickAnswer>, CmdError> {
        let tab = target(ctx, p.id)?;
        let host = hideable(tab)?;
        let answer = add_rule(ctx, tab, &host, &p.selector, &p.label)?;
        Ok(Outcome::Ready(answer))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_timeout_is_a_minute() {
        assert_eq!(PICK_TIMEOUT_MS, 60_000);
    }

    #[test]
    fn the_label_cap_is_far_over_what_the_picker_sends() {
        // The picker sends at most 80 characters (4 bytes each at worst); 8 times that is room for
        // the slack and a long way under what a page can make.
        const { assert!(MAX_LABEL_BYTES >= MAX_LABEL_CHARS * 4) };
        const { assert!(MAX_LABEL_BYTES <= 4_096) };
    }

    #[test]
    fn a_refusal_is_a_sentence_without_the_selector() {
        for e in [
            AddError::Duplicate,
            AddError::HostFull,
            AddError::TooManyHosts,
            AddError::BadHost,
            AddError::BadSelector(curtain::SelectorError::Syntax),
        ] {
            let msg = refused(e).message;
            assert!(
                !msg.is_empty() && !msg.contains('{') && !msg.contains('#'),
                "{msg}"
            );
        }
        assert_eq!(refused(AddError::Duplicate).code, ErrorCode::BadParams);
        assert_eq!(refused(AddError::HostFull).code, ErrorCode::Unavailable);
    }
}
