//! Passwords (P4, ADR-001 F10, R3, R4, R7): the vault's sixteen commands, behind the `passwords`
//! flag, and the engine's half of the forms script's reports.
//!
//! **R3.** No vault command is on the script surface: twelve are the window's (`Surfaces::UI`) and
//! four the engine's own (`Surfaces::INTERNAL`, the app's answers to vault effects).
//! `Registry::build` refuses a `vault.*` command that lists `Surface::Script`.
//!
//! **R7.** Filling and every change the person makes need a `UserGesture` (`Access::Gesture`);
//! only the window's input handler makes one. `vault.fill` also checks, in this order: the tab is
//! not private, an offer is open for it, the login is in that offer (and still saved), at least
//! `CLICK_GUARD_MS` passed since the offer was shown or moved, and the tab is still on the offer's
//! exact site.
//!
//! **R4, the engine's wall.** A vault report from a private tab (`on_web_event`, a commit, a close)
//! changes nothing and asks for nothing, and every command about a tab refuses a private one,
//! before it emits anything (`VaultNeverAdded` is written whatever the tab).
//!
//! **Secrets never enter the engine** (P4 decision 5): params, answers, events and effects carry
//! `LoginId`, `HoldId`, `PadId` and `Username` only, and no error names a username.
//!
//! - `vault.fill {tab?, login}`: fill a saved sign-in the offer list shows (also needs the web
//!   engine's `sign_in_forms`).
//! - `vault.closeOffer {tab?}`, `vault.answerPrompt {tab?, answer}`, `vault.removeNever {site}`.
//! - `vault.load {}`: the Passwords page asks for the index (`Effect::VaultLoadIndex` when it is not
//!   loaded).
//! - `vault.reveal {login}`, `vault.copyPassword {login}`, `vault.copyUsername {login}`.
//! - `vault.add {site, user, pad}`, `vault.edit {login, site?, user?, pad?}`, `vault.delete {logins}`.
//! - `vault.import {source}`: `"csv"` or `"search"`.
//! - Internal: `vault.indexLoaded {entries}`, `vault.compared {hold, same}`,
//!   `vault.imported {report}`, `vault.expire {}`.
//!
//! **Timers.** The sign-in tracker needs time to pass (a form gone in place is checked after
//! `SETTLE_MS`, a sign-in is dropped at the end of `SENT_WINDOW_MS`, a prompt after `HOLD_MAX_MS`):
//! one one-shot `Effect::Timer` on a `Wait::Timer` reply, armed for the earliest of those and kept
//! in the tracker (`Tracker::armed`). When it fires (`WebEvent::TimerFired`, `on_timer`) the expiry
//! runs (as `vault.expire` does) and the next one is armed. Nothing pending, no timer.
//!
//! **The flag.** `settings.set` calls `on_flag_change`: on, `SetFormsEnabled {on: true}`; off, every
//! hold dropped, `VaultOff` and `SetFormsEnabled {on: false}`.

use std::collections::BTreeSet;

use emblem_domain::vault::import::ImportReport;
use emblem_domain::vault::signin::{Armed, PendingField, Step, Tracker};
use emblem_domain::vault::{
    CLICK_GUARD_MS, CLIP_CLEAR_MS, FieldKind, HOLD_MAX_MS, Kept, OfferShown, PromptAnswer,
    SavePrompt, Site, offers,
};
use emblem_domain::{BrowserState, Event, Tab};
use emblem_primitives::{
    DisabledReason, ErrorCode, HoldId, LoginId, Millis, PadId, ReplyId, SecretRef, SiteUrl, TabId,
    Username,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{NoParams, target};
use crate::{
    Access, CmdError, Command, CommandSpec, Ctx, Effect, Example, ImportSource, Kind, Outcome,
    Surfaces, Wait, WebEvent, spec,
};

/// What every vault command says while the flag is off.
const PASSWORDS_OFF: DisabledReason = DisabledReason {
    code: ErrorCode::Unavailable,
    message: "passwords are off: turn on Passwords in Settings",
};

/// What `vault.fill` says when the web engine has no forms world.
const NO_FORMS: DisabledReason = DisabledReason {
    code: ErrorCode::Unavailable,
    message: "this web engine cannot fill sign-in forms",
};

/// What a command about a private tab says (R4).
const PRIVATE_TAB: &str = "passwords are never offered or saved in a private tab";

pub(super) fn all() -> Vec<CommandSpec> {
    vec![
        spec::<VaultFill>(),
        spec::<VaultCloseOffer>(),
        spec::<VaultAnswerPrompt>(),
        spec::<VaultRemoveNever>(),
        spec::<VaultLoad>(),
        spec::<VaultReveal>(),
        spec::<VaultCopyPassword>(),
        spec::<VaultCopyUsername>(),
        spec::<VaultAdd>(),
        spec::<VaultEdit>(),
        spec::<VaultDelete>(),
        spec::<VaultImport>(),
        spec::<VaultIndexLoaded>(),
        spec::<VaultCompared>(),
        spec::<VaultImported>(),
        spec::<VaultExpire>(),
    ]
}

/// `available` of every vault command: only with the flag on.
fn passwords_on(s: &BrowserState) -> Result<(), DisabledReason> {
    if s.settings.flags.passwords {
        Ok(())
    } else {
        Err(PASSWORDS_OFF)
    }
}

fn done() -> Result<Outcome<()>, CmdError> {
    Ok(Outcome::Ready(()))
}

/// The tab `id` names (the selected one when left out), which must not be private (R4).
fn vault_tab<'a>(ctx: &Ctx<'a>, id: Option<TabId>) -> Result<&'a Tab, CmdError> {
    let tab = target(ctx, id)?;
    if tab.private {
        return Err(CmdError::new(ErrorCode::Unavailable, PRIVATE_TAB));
    }
    Ok(tab)
}

/// The saved sign-in `login` of the index.
fn kept<'a>(ctx: &Ctx<'a>, login: LoginId) -> Result<&'a Kept, CmdError> {
    ctx.state()
        .vault
        .index
        .as_ref()
        .and_then(|index| index.iter().find(|k| k.id == login))
        .ok_or_else(|| CmdError::not_found(format!("no saved sign-in {login}")))
}

fn read_site(text: &str) -> Result<Site, CmdError> {
    Site::parse(text)
        .ok_or_else(|| CmdError::bad_params("the site must be a website's address (http or https)"))
}

fn read_user(text: &str) -> Result<Username, CmdError> {
    Username::new(text).ok_or_else(|| {
        CmdError::bad_params("a username is at most 512 bytes, with no control characters")
    })
}

/// Is (`site`, `user`) saved already, as another sign-in than `but`?
fn taken(ctx: &Ctx<'_>, site: &Site, user: &Username, but: Option<LoginId>) -> bool {
    ctx.state().vault.index.as_ref().is_some_and(|index| {
        index
            .iter()
            .any(|k| Some(k.id) != but && k.site == *site && k.user == *user)
    })
}

fn tab_of(st: &BrowserState, id: TabId) -> Option<&Tab> {
    st.strip_holding(id).and_then(|strip| strip.get(id))
}

/// A vault report about `id` counts: the flag is on and the tab is there and not private (R4).
fn counts(st: &BrowserState, id: TabId) -> Option<&Tab> {
    if !st.settings.flags.passwords {
        return None;
    }
    tab_of(st, id).filter(|t| !t.private)
}

// ---- the tracker's steps, the prompt and the one timer -----------------------------------------

/// What a call changes of the sign-ins in flight: the tracker and the prompt as they will be, so
/// that the steps of one call see each other (the state is the one before the call).
struct Flight {
    tracker: Tracker,
    prompt: Option<SavePrompt>,
    /// The window's selected tab when the call began.
    selected: Option<TabId>,
}

impl Flight {
    fn of(st: &BrowserState) -> Flight {
        Flight {
            tracker: st.vault.signin.clone(),
            prompt: st.vault.prompt.clone(),
            selected: st.strip.selected,
        }
    }

    /// Each step as an effect or an event. One prompt at a time, and a prompt belongs to its tab
    /// (review L1): a new one replaces the one up (whose hold is dropped) only when that one is the
    /// same tab's, or when the new one is the selected tab's. A prompt of another tab that is not
    /// selected never replaces it: the new one's hold is dropped instead.
    fn steps(&mut self, ctx: &mut Ctx<'_>, steps: Vec<Step>) {
        for step in steps {
            match step {
                Step::Nothing => {}
                Step::Check { tab, hold } => ctx.effect(Effect::VaultCheckSignIn { tab, hold }),
                Step::Compare { hold, login } => ctx.effect(Effect::VaultCompare { hold, login }),
                Step::Drop { hold } => ctx.effect(Effect::VaultDropHold { hold }),
                Step::Prompt(prompt) => {
                    let yields = self.prompt.as_ref().is_some_and(|up| {
                        up.tab != prompt.tab && self.selected != Some(prompt.tab)
                    });
                    if yields {
                        ctx.effect(Effect::VaultDropHold { hold: prompt.hold });
                        continue;
                    }
                    self.close_prompt(ctx);
                    ctx.emit(Event::VaultPromptShown {
                        prompt: prompt.clone(),
                    });
                    self.prompt = Some(prompt);
                }
            }
        }
    }

    fn close_prompt(&mut self, ctx: &mut Ctx<'_>) {
        if let Some(old) = self.prompt.take() {
            ctx.effect(Effect::VaultDropHold { hold: old.hold });
            ctx.emit(Event::VaultPromptClosed { tab: old.tab });
        }
    }

    /// Time passed: the tracker's expiry, and a prompt older than `HOLD_MAX_MS` goes (its hold is
    /// gone from the web engine by then). The timer that fired is spent.
    fn expire(&mut self, ctx: &mut Ctx<'_>) {
        let now = ctx.now();
        let steps = self.tracker.expire(now);
        self.steps(ctx, steps);
        if self
            .prompt
            .as_ref()
            .is_some_and(|p| now.0.saturating_sub(p.shown_at.0) >= HOLD_MAX_MS)
        {
            self.close_prompt(ctx);
        }
        self.tracker.set_armed(None);
    }

    /// Arms the one timer for the earliest thing due, unless the one armed comes first; emits the
    /// tracker if it changed.
    fn finish(mut self, ctx: &mut Ctx<'_>) {
        let now = ctx.now();
        let prompt_due = self
            .prompt
            .as_ref()
            .map(|p| Millis(p.shown_at.0.saturating_add(HOLD_MAX_MS)));
        let due = [self.tracker.next_due(), prompt_due]
            .into_iter()
            .flatten()
            .min();
        match due {
            None => self.tracker.set_armed(None),
            Some(due) => {
                let soon_enough = self
                    .tracker
                    .armed()
                    .is_some_and(|a| a.due <= due && a.due > now);
                if !soon_enough {
                    let reply = ctx.pending(Wait::Timer);
                    ctx.effect(Effect::Timer {
                        after_ms: due.0.saturating_sub(now.0),
                        reply,
                    });
                    self.tracker.set_armed(Some(Armed { reply, due }));
                }
            }
        }
        if self.tracker != ctx.state().vault.signin {
            ctx.emit(Event::VaultSignIn {
                tracker: self.tracker,
            });
        }
    }
}

// ---- the offer list ----------------------------------------------------------------------------

/// Shows `tab`'s offer for a field on `site` from `index`: nothing when nothing is offered (an
/// offer up for the tab goes); the same offer at the same place stays as it is (its click guard
/// keeps running); anything else is shown now (a move re-arms the guard).
fn show_offer(ctx: &mut Ctx<'_>, field: PendingField, index: &[Kept]) {
    let (tab, site, kind, wide, rect) = field;
    let found = offers(&site, kind, wide, index);
    let open = ctx.state().vault.offer.as_ref().filter(|o| o.tab == tab);
    if found.exact.is_empty() && found.siblings.is_empty() {
        if open.is_some() {
            ctx.emit(Event::VaultOfferClosed { tab });
        }
        return;
    }
    if open.is_some_and(|o| o.site == site && o.kind == kind && o.rect == rect && o.offers == found)
    {
        return;
    }
    ctx.emit(Event::VaultOfferShown {
        offer: OfferShown {
            tab,
            site,
            kind,
            rect,
            offers: found,
            shown_at: ctx.now(),
        },
    });
}

/// The site of `page`, if it is the site `tab` is on: a report from a page that is leaving (or
/// one the web engine named by the address the tab is going to) is not the tab's (review H1).
fn page_site(tab: &Tab, page: &SiteUrl) -> Option<Site> {
    let site = Site::of_url(page)?;
    (tab.url.as_ref().and_then(Site::of_url).as_ref() == Some(&site)).then_some(site)
}

/// May `tab` show an offer for a field on `page`: it is the selected tab, and `page` is on the
/// site the tab is on? Then that site.
fn field_site(st: &BrowserState, tab: &Tab, page: &SiteUrl) -> Option<Site> {
    if st.strip.selected != Some(tab.id) {
        return None;
    }
    page_site(tab, page)
}

fn close_offer_of(ctx: &mut Ctx<'_>, tab: TabId, flight: &mut Flight) {
    if ctx
        .state()
        .vault
        .offer
        .as_ref()
        .is_some_and(|o| o.tab == tab)
    {
        ctx.emit(Event::VaultOfferClosed { tab });
    }
    if flight.tracker.pending_field().is_some_and(|f| f.0 == tab) {
        flight.tracker.set_pending_field(None);
    }
}

// ---- the engine's hooks ------------------------------------------------------------------------

/// The seven `SignIn*` web events, from `tab.webEvent` (`cmds/tab.rs`), after its internal-tab check.
/// With the flag off, or from a tab that is private or not there, nothing at all (R4).
pub(super) fn on_web_event(ctx: &mut Ctx<'_>, ev: &WebEvent) {
    let st = ctx.state();
    let id = match ev {
        WebEvent::SignInField { tab, .. }
        | WebEvent::SignInFieldLeft { tab }
        | WebEvent::SignInSent { tab, .. }
        | WebEvent::SignInName { tab, .. }
        | WebEvent::SignInFormsGone { tab }
        | WebEvent::SignInRefused { tab }
        | WebEvent::SignInChecked { tab, .. } => *tab,
        _ => return,
    };
    let Some(tab) = counts(st, id) else {
        return;
    };
    let now = ctx.now();
    let mut flight = Flight::of(st);
    match ev {
        WebEvent::SignInField {
            page,
            kind,
            wide,
            rect,
            ..
        } => {
            let Some(site) = field_site(st, tab, page) else {
                return;
            };
            let field = (id, site, *kind, *wide, *rect);
            match &st.vault.index {
                Some(index) => show_offer(ctx, field, index),
                None => {
                    // Asked once; the field waits for the answer (`vault.indexLoaded`).
                    if flight.tracker.pending_field().is_none() {
                        ctx.effect(Effect::VaultLoadIndex);
                    }
                    flight.tracker.set_pending_field(Some(field));
                }
            }
        }
        WebEvent::SignInFieldLeft { .. } => close_offer_of(ctx, id, &mut flight),
        WebEvent::SignInSent {
            page, user, hold, ..
        } => match page_site(tab, page) {
            Some(site) => {
                // The saved list decides between a prompt and a compare: load it now.
                if st.vault.index.is_none() && flight.tracker.pending_field().is_none() {
                    ctx.effect(Effect::VaultLoadIndex);
                }
                let steps =
                    flight
                        .tracker
                        .on_sent(id, site, user.clone(), *hold, now, &st.vault.never);
                flight.steps(ctx, steps);
            }
            // Not the tab's site: held for nothing (review H1).
            None => ctx.effect(Effect::VaultDropHold { hold: *hold }),
        },
        WebEvent::SignInName { page, user, .. } => {
            if let Some(site) = page_site(tab, page) {
                let steps = flight.tracker.on_first_step(id, site, user.clone(), now);
                flight.steps(ctx, steps);
            }
        }
        WebEvent::SignInFormsGone { .. } => {
            let steps = flight.tracker.on_forms_gone(id, now);
            flight.steps(ctx, steps);
        }
        WebEvent::SignInRefused { .. } => {
            let steps = flight.tracker.on_refused(id);
            flight.steps(ctx, steps);
        }
        WebEvent::SignInChecked {
            hold, password_box, ..
        } => {
            let index = st.vault.index.as_deref().unwrap_or_default();
            let steps =
                flight
                    .tracker
                    .on_checked(id, *hold, *password_box, now, &st.vault.never, index);
            flight.steps(ctx, steps);
        }
        _ => return,
    }
    flight.finish(ctx);
}

/// `tab` committed a new main-frame document (`tab.webEvent`'s `Committed`): its offer goes (the
/// page it was for went), and its sign-in in flight is checked.
pub(super) fn on_committed(ctx: &mut Ctx<'_>, id: TabId) {
    let st = ctx.state();
    if counts(st, id).is_none() {
        return;
    }
    let mut flight = Flight::of(st);
    close_offer_of(ctx, id, &mut flight);
    let steps = flight.tracker.on_committed(id, ctx.now());
    flight.steps(ctx, steps);
    flight.finish(ctx);
}

/// `tab`'s page has loaded (`tab.webEvent`'s `LoadFinished`): a sign-in in flight whose tab
/// committed a new document since is checked again, now that the document's forms script is
/// there (review M1).
pub(super) fn on_load_finished(ctx: &mut Ctx<'_>, id: TabId) {
    let st = ctx.state();
    if counts(st, id).is_none() {
        return;
    }
    let mut flight = Flight::of(st);
    let steps = flight.tracker.on_load_finished(id, ctx.now());
    flight.steps(ctx, steps);
    flight.finish(ctx);
}

/// The person takes `tab` to another page (an address, back, forward), said before the web engine
/// is told to go: the page being left is asked whether its password box is still there, and that
/// answer decides a sign-in it sent (#15).
pub(super) fn on_leaving(ctx: &mut Ctx<'_>, tab: &Tab) {
    let st = ctx.state();
    if !tab.life.has_view() || counts(st, tab.id).is_none() {
        return;
    }
    let mut flight = Flight::of(st);
    let steps = flight.tracker.on_leaving(tab.id, ctx.now());
    flight.steps(ctx, steps);
    flight.finish(ctx);
}

/// `tab` is closing (`tab::close_tab_events`): the web engine drops its held passwords. The state
/// forgets the rest when `Event::TabClosed` is applied (`VaultState::forget_tab`), so that closing
/// many tabs in one call is right.
pub(super) fn on_tab_closed(ctx: &mut Ctx<'_>, tab: &Tab) {
    let st = ctx.state();
    if tab.private || !st.settings.flags.passwords {
        return;
    }
    let mut holds = st.vault.signin.holds_of(tab.id);
    if let Some(prompt) = st.vault.prompt.as_ref().filter(|p| p.tab == tab.id) {
        holds.push(prompt.hold);
    }
    let holds: BTreeSet<HoldId> = holds.into_iter().collect();
    for hold in holds {
        ctx.effect(Effect::VaultDropHold { hold });
    }
}

/// A one-shot timer fired (`tab.webEvent`'s `TimerFired`): the vault's, if it is the one armed.
pub(super) fn on_timer(ctx: &mut Ctx<'_>, reply: ReplyId) {
    let st = ctx.state();
    if !st.settings.flags.passwords || st.vault.signin.armed().map(|a| a.reply) != Some(reply) {
        return;
    }
    let mut flight = Flight::of(st);
    flight.expire(ctx);
    flight.finish(ctx);
}

/// The `passwords` flag changed (`settings.set`): the web engine installs the forms script in new
/// views, or removes it from every one; off, every held password goes and the vault's runtime
/// state is dropped (`VaultOff`).
pub(super) fn on_flag_change(ctx: &mut Ctx<'_>, on: bool) {
    if !on {
        let st = ctx.state();
        let mut holds: BTreeSet<HoldId> = st.vault.signin.holds().into_iter().collect();
        holds.extend(st.vault.prompt.as_ref().map(|p| p.hold));
        for hold in holds {
            ctx.effect(Effect::VaultDropHold { hold });
        }
        ctx.emit(Event::VaultOff);
    }
    ctx.effect(Effect::SetFormsEnabled { on });
}

// ---- params ----------------------------------------------------------------------------------

/// `{tab?}`: a tab, the selected one when left out.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct TabParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tab: Option<TabId>,
}

/// `vault.fill {tab?, login}`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct FillParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tab: Option<TabId>,
    pub login: LoginId,
}

/// `vault.answerPrompt {tab?, answer}`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct AnswerParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tab: Option<TabId>,
    pub answer: PromptAnswer,
}

/// `vault.removeNever {site}`: a site of the Never list, as it is listed (`Site::text`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct NeverParams {
    pub site: String,
}

/// `{login}`: one saved sign-in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct LoginParams {
    pub login: LoginId,
}

/// `vault.add {site, user, pad}`: the password is in the app's pad `pad`. `site` and `user` are
/// the text the person typed: the command reads them (`Site::parse`, `Username::new`) and answers
/// `BadParams` with the rule when they are not a site or a username.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct AddParams {
    pub site: String,
    pub user: String,
    pub pad: PadId,
}

/// `vault.edit {login, site?, user?, pad?}`: what is left out stays. Text as for `vault.add`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct EditParams {
    pub login: LoginId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub site: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pad: Option<PadId>,
}

/// `vault.delete {logins}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct DeleteParams {
    pub logins: Vec<LoginId>,
}

/// `vault.import {source}`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ImportParams {
    pub source: ImportSource,
}

/// `vault.indexLoaded {entries}`: the app's answer to `Effect::VaultLoadIndex`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct IndexParams {
    pub entries: Vec<Kept>,
}

/// `vault.compared {hold, same}`: the app's answer to `Effect::VaultCompare`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ComparedParams {
    pub hold: HoldId,
    pub same: bool,
}

/// `vault.imported {report}`: the app's answer to `Effect::VaultImport`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ImportedParams {
    pub report: ImportReport,
}

// ---- the window's commands -------------------------------------------------------------------

/// The `Command` boilerplate of a vault command: its constants, the flag, and its examples.
macro_rules! vault_command {
    (
        $(#[$doc:meta])*
        $name:ident, $id:literal, $access:expr, $surfaces:expr, $params:ty,
        examples: $examples:expr,
        run: $run:expr
    ) => {
        $(#[$doc])*
        pub(crate) struct $name;

        impl Command for $name {
            const ID: &'static str = $id;
            const KIND: Kind = Kind::Action;
            const ACCESS: Access = $access;
            const SURFACES: Surfaces = $surfaces;
            type Params = $params;
            type Output = ();

            fn available(s: &BrowserState) -> Result<(), DisabledReason> {
                passwords_on(s)
            }

            fn examples() -> Vec<Example<$params>> {
                $examples
            }

            fn run(ctx: &mut Ctx<'_>, p: $params) -> Result<Outcome<()>, CmdError> {
                let run: fn(&mut Ctx<'_>, $params) -> Result<Outcome<()>, CmdError> = $run;
                run(ctx, p)
            }
        }
    };
}

/// `vault.fill {tab?, login}`, UI, a gesture: fill the sign-in `login` of the offer that is open on
/// the tab (the selected one when left out). Refused unless the tab is not private, an offer is
/// open for it, `login` is in that offer and still saved, the offer has been where it is for
/// `CLICK_GUARD_MS`, and the tab is still on the offer's site. Then `Effect::VaultFill` (the
/// username alone for a first step's name box) and the offer closes.
pub(crate) struct VaultFill;

impl Command for VaultFill {
    const ID: &'static str = "vault.fill";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Gesture;
    const SURFACES: Surfaces = Surfaces::UI;
    type Params = FillParams;
    type Output = ();

    /// With the flag on and a web engine that can fill (`BrowserState::has_sign_in_forms`, from
    /// `Capabilities::sign_in_forms`).
    fn available(s: &BrowserState) -> Result<(), DisabledReason> {
        passwords_on(s)?;
        if s.has_sign_in_forms {
            Ok(())
        } else {
            Err(NO_FORMS)
        }
    }

    fn examples() -> Vec<Example<FillParams>> {
        vec![
            Example::ok(
                FillParams {
                    tab: None,
                    login: LoginId(1),
                },
                "fills the saved sign-in the open offer lists, and the offer closes",
            ),
            Example::err(
                FillParams {
                    tab: None,
                    login: LoginId(99),
                },
                ErrorCode::BadParams,
                "a sign-in the offer does not list",
            ),
        ]
    }

    fn run(ctx: &mut Ctx<'_>, p: FillParams) -> Result<Outcome<()>, CmdError> {
        let tab = vault_tab(ctx, p.tab)?;
        let offer = ctx
            .state()
            .vault
            .offer
            .as_ref()
            .filter(|o| o.tab == tab.id)
            .ok_or_else(|| CmdError::new(ErrorCode::Unavailable, "no offer is open on this tab"))?;
        if !offer.offers.exact.contains(&p.login) && !offer.offers.siblings.contains(&p.login) {
            return Err(CmdError::bad_params(
                "that saved sign-in is not offered here",
            ));
        }
        kept(ctx, p.login)?;
        // The offer's ids are a snapshot: the index as it is now must still offer the login for
        // the offer's site, in the same group (review M2). `wide` is not kept in the offer; with
        // it, the exact group is the same and the siblings are a superset, so a sibling that the
        // offer listed must still be one.
        let now = offers(
            &offer.site,
            offer.kind,
            true,
            ctx.state().vault.index.as_deref().unwrap_or_default(),
        );
        let still = if offer.offers.exact.contains(&p.login) {
            now.exact.contains(&p.login)
        } else {
            now.siblings.contains(&p.login)
        };
        if !still {
            return Err(CmdError::bad_params(
                "that saved sign-in is not offered here any more",
            ));
        }
        if ctx.now().0.saturating_sub(offer.shown_at.0) < CLICK_GUARD_MS {
            return Err(CmdError::new(
                ErrorCode::Unavailable,
                "the offer has only just appeared or moved: click again",
            ));
        }
        if tab.url.as_ref().and_then(Site::of_url).as_ref() != Some(&offer.site) {
            return Err(CmdError::new(
                ErrorCode::Unavailable,
                "the page is no longer on the site of the offer",
            ));
        }
        ctx.effect(Effect::VaultFill {
            tab: tab.id,
            site: offer.site.clone(),
            login: p.login,
            name_only: offer.kind == FieldKind::FirstStepName,
        });
        ctx.emit(Event::VaultOfferClosed { tab: tab.id });
        done()
    }
}

vault_command!(
    /// `vault.closeOffer {tab?}`, UI: the offer list goes (Esc, a click outside).
    VaultCloseOffer, "vault.closeOffer", Access::Open, Surfaces::UI, TabParams,
    examples: vec![Example::ok(TabParams { tab: None }, "the offer list of the selected tab goes")],
    run: |ctx, p| {
        let tab = vault_tab(ctx, p.tab)?;
        let mut flight = Flight::of(ctx.state());
        close_offer_of(ctx, tab.id, &mut flight);
        flight.finish(ctx);
        done()
    }
);

vault_command!(
    /// `vault.answerPrompt {tab?, answer}`, UI, a gesture: Save (Update), Not now, Never. The
    /// prompt must be the tab's, and the tab not private (refused before anything is emitted:
    /// `VaultNeverAdded` is written).
    VaultAnswerPrompt, "vault.answerPrompt", Access::Gesture, Surfaces::UI, AnswerParams,
    examples: vec![
        Example::ok(
            AnswerParams { tab: None, answer: PromptAnswer::Save },
            "saves the held password (`Effect::VaultSave`) and the prompt goes",
        ),
        Example::ok(
            AnswerParams { tab: None, answer: PromptAnswer::Never },
            "the site goes on the Never list and the held password is dropped",
        ),
        Example::err(
            AnswerParams { tab: Some(TabId(2)), answer: PromptAnswer::NotNow },
            ErrorCode::NotFound,
            "tab 2 has no save prompt",
        ),
    ],
    run: |ctx, p| {
        let tab = vault_tab(ctx, p.tab)?;
        let prompt = ctx
            .state()
            .vault
            .prompt
            .as_ref()
            .filter(|pr| pr.tab == tab.id)
            .ok_or_else(|| CmdError::not_found("this tab has no save prompt"))?
            .clone();
        match p.answer {
            PromptAnswer::Save => ctx.effect(Effect::VaultSave {
                secret: SecretRef::Hold(prompt.hold),
                site: prompt.site.clone(),
                user: prompt.user.clone(),
                replace: prompt.update_of,
            }),
            PromptAnswer::NotNow => ctx.effect(Effect::VaultDropHold { hold: prompt.hold }),
            PromptAnswer::Never => {
                ctx.emit(Event::VaultNeverAdded { site: prompt.site.text() });
                ctx.effect(Effect::VaultDropHold { hold: prompt.hold });
            }
        }
        ctx.emit(Event::VaultPromptClosed { tab: tab.id });
        done()
    }
);

vault_command!(
    /// `vault.removeNever {site}`, UI, a gesture: the site leaves the Never list.
    VaultRemoveNever, "vault.removeNever", Access::Gesture, Surfaces::UI, NeverParams,
    examples: vec![
        Example::ok(
            NeverParams { site: "https://never.example".to_owned() },
            "a sign-in there may be saved again",
        ),
        Example::err(
            NeverParams { site: "https://example.com".to_owned() },
            ErrorCode::NotFound,
            "not on the Never list",
        ),
    ],
    run: |ctx, p| {
        let never = &ctx.state().vault.never;
        let site = if never.contains(&p.site) {
            p.site
        } else {
            Site::parse(&p.site)
                .map(|s| s.text())
                .filter(|s| never.contains(s))
                .ok_or_else(|| CmdError::not_found("that site is not on the Never list"))?
        };
        ctx.emit(Event::VaultNeverRemoved { site });
        done()
    }
);

vault_command!(
    /// `vault.load {}`, UI: the Passwords page asks for the index (`Effect::VaultLoadIndex` when
    /// it is not loaded; nothing when it is).
    VaultLoad, "vault.load", Access::Open, Surfaces::UI, NoParams,
    examples: vec![Example::ok(NoParams {}, "the index is loaded already: nothing to do")],
    run: |ctx, _| {
        if ctx.state().vault.index.is_none() {
            ctx.effect(Effect::VaultLoadIndex);
        }
        done()
    }
);

vault_command!(
    /// `vault.reveal {login}`, UI, a gesture: Touch ID, then the password on the page for 15 s.
    VaultReveal, "vault.reveal", Access::Gesture, Surfaces::UI, LoginParams,
    examples: vec![
        Example::ok(LoginParams { login: LoginId(1) }, "asks the app to show it (`Effect::VaultReveal`)"),
        Example::err(LoginParams { login: LoginId(99) }, ErrorCode::NotFound, "no such saved sign-in"),
    ],
    run: |ctx, p| {
        kept(ctx, p.login)?;
        ctx.effect(Effect::VaultReveal { login: p.login });
        done()
    }
);

vault_command!(
    /// `vault.copyPassword {login}`, UI, a gesture: Touch ID, then the clipboard for 90 s.
    VaultCopyPassword, "vault.copyPassword", Access::Gesture, Surfaces::UI, LoginParams,
    examples: vec![
        Example::ok(LoginParams { login: LoginId(1) }, "copied, cleared after 90 s"),
        Example::err(LoginParams { login: LoginId(99) }, ErrorCode::NotFound, "no such saved sign-in"),
    ],
    run: |ctx, p| {
        kept(ctx, p.login)?;
        ctx.effect(Effect::VaultCopyPassword {
            login: p.login,
            clear_after_ms: CLIP_CLEAR_MS,
        });
        done()
    }
);

vault_command!(
    /// `vault.copyUsername {login}`, UI, a gesture: a normal copy (`Effect::CopyText`).
    VaultCopyUsername, "vault.copyUsername", Access::Gesture, Surfaces::UI, LoginParams,
    examples: vec![
        Example::ok(LoginParams { login: LoginId(1) }, "the username is on the clipboard"),
        Example::err(LoginParams { login: LoginId(99) }, ErrorCode::NotFound, "no such saved sign-in"),
    ],
    run: |ctx, p| {
        let k = kept(ctx, p.login)?;
        ctx.effect(Effect::CopyText {
            text: k.user.as_str().into(),
        });
        done()
    }
);

vault_command!(
    /// `vault.add {site, user, pad}`, UI, a gesture: a new saved sign-in from the Passwords page,
    /// its password in the app's pad `pad`. Not one that is saved already (edit that one): refused
    /// here when the index lists it, and the app's write is add-only (`replace: None`), so with no
    /// index loaded it still never overwrites one (V-M4).
    VaultAdd, "vault.add", Access::Gesture, Surfaces::UI, AddParams,
    examples: vec![
        Example::ok(
            AddParams {
                site: "new.example".to_owned(),
                user: "t4-user".to_owned(),
                pad: PadId(1),
            },
            "saves it for https://new.example (`Effect::VaultSave`)",
        ),
        Example::err(
            AddParams {
                site: "android://key@com.vendor.app/".to_owned(),
                user: "t4-user".to_owned(),
                pad: PadId(1),
            },
            ErrorCode::BadParams,
            "not a website",
        ),
    ],
    run: |ctx, p| {
        let site = read_site(&p.site)?;
        let user = read_user(&p.user)?;
        if taken(ctx, &site, &user, None) {
            return Err(CmdError::bad_params(
                "a sign-in with that site and username is saved already: edit it",
            ));
        }
        ctx.effect(Effect::VaultSave {
            secret: SecretRef::Pad(p.pad),
            site,
            user,
            replace: None,
        });
        done()
    }
);

vault_command!(
    /// `vault.edit {login, site?, user?, pad?}`, UI, a gesture: what is left out stays.
    VaultEdit, "vault.edit", Access::Gesture, Surfaces::UI, EditParams,
    examples: vec![
        Example::ok(
            EditParams {
                login: LoginId(1),
                site: None,
                user: Some("t4-renamed".to_owned()),
                pad: None,
            },
            "a new username, the same password (`Effect::VaultEdit`)",
        ),
        Example::err(
            EditParams { login: LoginId(99), site: None, user: None, pad: Some(PadId(1)) },
            ErrorCode::NotFound,
            "no such saved sign-in",
        ),
    ],
    run: |ctx, p| {
        let k = kept(ctx, p.login)?;
        let site = match &p.site {
            Some(text) => read_site(text)?,
            None => k.site.clone(),
        };
        let user = match &p.user {
            Some(text) => read_user(text)?,
            None => k.user.clone(),
        };
        if taken(ctx, &site, &user, Some(p.login)) {
            return Err(CmdError::bad_params(
                "another saved sign-in has that site and username",
            ));
        }
        ctx.effect(Effect::VaultEdit {
            login: p.login,
            site,
            user,
            secret: p.pad.map(SecretRef::Pad),
        });
        done()
    }
);

vault_command!(
    /// `vault.delete {logins}`, UI, a gesture (the page asks first). Every one must be saved.
    VaultDelete, "vault.delete", Access::Gesture, Surfaces::UI, DeleteParams,
    examples: vec![
        Example::ok(DeleteParams { logins: vec![LoginId(1)] }, "asks the app to delete it"),
        Example::err(DeleteParams { logins: vec![LoginId(1), LoginId(99)] }, ErrorCode::NotFound, "one is not saved: none is deleted"),
        Example::err(DeleteParams { logins: vec![] }, ErrorCode::BadParams, "nothing to delete"),
    ],
    run: |ctx, p| {
        if p.logins.is_empty() {
            return Err(CmdError::bad_params("name at least one saved sign-in"));
        }
        let mut logins = Vec::with_capacity(p.logins.len());
        for login in p.logins {
            kept(ctx, login)?;
            if !logins.contains(&login) {
                logins.push(login);
            }
        }
        ctx.effect(Effect::VaultDelete { logins });
        done()
    }
);

vault_command!(
    /// `vault.import {source}`, UI, a gesture: a CSV file, or Search's keychain items
    /// (`Effect::VaultImport`; the app answers with `vault.imported`).
    VaultImport, "vault.import", Access::Gesture, Surfaces::UI, ImportParams,
    examples: vec![Example::ok(ImportParams { source: ImportSource::Csv }, "the app asks for a file")],
    run: |ctx, p| {
        ctx.effect(Effect::VaultImport { source: p.source });
        done()
    }
);

// ---- the engine's own: the app's answers -----------------------------------------------------

vault_command!(
    /// `vault.indexLoaded {entries}`, internal: the saved sign-ins' metadata. A sign-in field that
    /// waited for it gets its offer now, if it is still the selected tab's.
    VaultIndexLoaded, "vault.indexLoaded", Access::Open, Surfaces::INTERNAL, IndexParams,
    examples: vec![Example::ok(IndexParams { entries: vec![] }, "nothing is saved")],
    run: |ctx, p| {
        let st = ctx.state();
        let mut flight = Flight::of(st);
        let waiting = flight.tracker.pending_field().cloned();
        flight.tracker.set_pending_field(None);
        ctx.emit(Event::VaultIndexLoaded {
            entries: p.entries.clone(),
        });
        // The open offer's ids are the old index's: it is worked out again from the new one (the
        // same stays as it is; a change re-arms its guard; nothing left closes it) (review M2).
        if let Some(open) = st.vault.offer.as_ref()
            && waiting.as_ref().is_none_or(|f| f.0 != open.tab)
        {
            // `wide` is not kept in the offer: an offer with siblings was wide.
            let wide = !open.offers.siblings.is_empty();
            let field = (open.tab, open.site.clone(), open.kind, wide, open.rect);
            show_offer(ctx, field, &p.entries);
        }
        if let Some(field) = waiting {
            let still = counts(st, field.0)
                .and_then(|tab| tab.url.as_ref().map(|u| (tab, u)))
                .is_some_and(|(tab, url)| {
                    field_site(st, tab, url).as_ref() == Some(&field.1)
                });
            if still {
                show_offer(ctx, field, &p.entries);
            }
        }
        flight.finish(ctx);
        done()
    }
);

vault_command!(
    /// `vault.compared {hold, same}`, internal: the held password is the saved one (nothing more
    /// to do), or not ("Update password?").
    VaultCompared, "vault.compared", Access::Open, Surfaces::INTERNAL, ComparedParams,
    examples: vec![Example::ok(
        ComparedParams { hold: HoldId(8), same: false },
        "another password than the saved one: the prompt asks to update it",
    )],
    run: |ctx, p| {
        let mut flight = Flight::of(ctx.state());
        let steps = flight.tracker.on_compared(p.hold, p.same, ctx.now());
        flight.steps(ctx, steps);
        flight.finish(ctx);
        done()
    }
);

vault_command!(
    /// `vault.imported {report}`, internal: what an import did (`VaultState::last_import`).
    VaultImported, "vault.imported", Access::Open, Surfaces::INTERNAL, ImportedParams,
    examples: vec![Example::ok(ImportedParams { report: ImportReport::default() }, "the page shows the report")],
    run: |ctx, p| {
        let mut flight = Flight::of(ctx.state());
        flight.tracker.set_last_import(p.report);
        flight.finish(ctx);
        done()
    }
);

vault_command!(
    /// `vault.expire {}`, internal: what the tracker's timer does (`on_timer`), on demand.
    VaultExpire, "vault.expire", Access::Open, Surfaces::INTERNAL, NoParams,
    examples: vec![Example::ok(NoParams {}, "drops what is too old and checks what has settled")],
    run: |ctx, _| {
        let mut flight = Flight::of(ctx.state());
        flight.expire(ctx);
        flight.finish(ctx);
        done()
    }
);
