//! Consequential actions confirmed by Emblem (ADR-010 decision 5, MCP 3e-i): the held call.
//!
//! After the mode (`agent_access::permits`) and the origin grant (`Engine::check_origin`), a
//! page-acting call of an approved agent session passes a third gate here. Emblem, never the
//! agent, decides whether it is consequential, from facts it reads in the page itself:
//!
//! 1. **Plan** (`plan`): what the call would do. `agent.act` click and double click are a click,
//!    check is a tick (a click on anything but a real checkbox), press is Enter, Space or a key that
//!    writes, fill is typing, select is a choice; `agent.fillForm` types into every field it names; `tab.navigate` and
//!    `tab.new` with an address open that address; `agent.handleDialog` with `accept` answers OK to
//!    the page's own question, a `confirm` or a `prompt`, and is always held (#176): that is what a
//!    page asks before it deletes or sends. An `alert` and a Cancel are not. Anything else (hover,
//!    scroll, focus, a key that only moves, every read) is never held. What it does in a frame of
//!    the page still reads the facts, for the frame's origin (step 2); a question a frame asks
//!    names its origin itself.
//!
//!    An address (a navigation, a new tab, a link clicked) is judged by ADR-011's exfiltration
//!    budget (`emblem_domain::consequence::DataBudget`, kept in the session's `SessionOrigins`):
//!    no data, or an origin the person granted, costs nothing; more than 256 data bytes is held
//!    at once; so is the address that would take its site past 1,024 unasked bytes, or the
//!    session past 8,192. One that passes unasked is charged before it runs. **Allow once** of an
//!    address starts its site again at 0; Deny leaves the totals as they were.
//!
//!    One ask at a time (ADR-011 decision 2): a call that would be held while another ask of its
//!    session waits (an origin prompt, a bar, a Touch ID sheet) is refused at once, "an ask from
//!    this session is already waiting", never queued.
//! 2. **Facts** (`Wait::AgentFacts`): for an element, `Effect::AgentElementFacts` reads what the
//!    target elements are in the page's isolated world, and the call answers `Pending` with an
//!    outer reply of its own. Nothing of the call has run yet. They say the origin of the document
//!    the elements are in: a frame of another site needs that site's own grant, and is judged for
//!    risk as that site (the tab's address was all `check_origin` could see).
//! 3. **Classify** (`emblem_domain::consequence`): not consequential, the call runs now, and its
//!    answer is the outer reply's. Consequential, it is held: `Effect::AskAgentConfirm` for the
//!    app's confirmation bar and an `AGENT_CONFIRM_ASK_MS` timer (`Wait::AgentConfirm`). A
//!    navigation is classified at once, from its address.
//! 4. **The person** (`WebEvent::AgentConfirmDecided`, sent only by the bar's click): **Deny**, Esc
//!    and the timer answer "the person declined: …". **Allow once** reads the facts again
//!    (`Rechecking`): if they are not what the person was shown, "the page changed; ask again";
//!    if they are, the call runs, once. A page's question must still be the one waiting. Nothing is remembered: the next call is asked again.
//! 5. **A high-risk site** (MCP 3e-ii, `emblem_domain::high_risk::risk_of`, with the settings at
//!    the time of the ask): the ask carries `Risk::High` and the bar says Touch ID is needed.
//!    **Allow once** then asks the app's authenticator (`Effect::ProveAgentConfirm`, a stage of
//!    its own: `Wait::AgentProve` and its timer). Only `WebEvent::AgentConfirmProved` with
//!    `Proof::Allowed`, which only the app's own authenticator callback sends, goes on to the
//!    check of step 4. `Denied` (cancelled or failed) and the timer answer "the person declined:
//!    …"; `NotPossible` answers "this site needs Touch ID or your password, and this Mac can't
//!    ask: …". The bar's Allow alone never runs such a call.
//! 6. **Full access** (ADR-015), when the person gave the session that: an address is never held,
//!    and of the rest only what `under_full_access` keeps (secrets, payment, files, permissions).
//!    But the first call that uses the page of a high-risk site (`hold_for_site`), reads too, or
//!    that acts in a frame of one, is held as `Consequence::Site`: **Allow** and Touch ID open that
//!    site for the rest of the session, and the call is then judged from the start.
//! 7. The session's end answers a held call "session ended" (`Engine::end_agent_session`).
//!
//! Every stage has a reply of its own (so a stage's timer can never answer another stage), and
//! `Engine::relay` maps each to the outer reply the caller holds: whatever ends a stage (its
//! answer, a closed tab, a crash, a profile switch) reaches the caller through `Engine::deliver`.
//! No stage reply is ever the caller's, and no typed value is in any effect before **Allow**.

use std::collections::BTreeSet;

use emblem_domain::agent_activity::{ConfirmOutcome, Decision};
use emblem_domain::consequence::{
    AnswerWith, ConfirmAsk, Consequence, DataBudget, ElementFacts, Gesture, Navigation, Risk,
    classify_element, classify_pick, money_word, under_full_access,
};
use emblem_domain::dialogs::{DialogKind, MAX_ANSWER};
use emblem_domain::high_risk::{Category, risk_of};
use emblem_primitives::{DialogId, ErrorCode, ReplyId, SiteUrl, TabId, WebOrigin};
use serde_json::Value;

use super::Engine;
use super::audit::ConfirmStep;
use crate::agent_access::AgentGrant;
use crate::{Call, Effect, EngineError, Host, Outcome, Proof, Wait, WebEngine};

/// One held call, by the reply of the stage it is in.
#[derive(Debug, Clone)]
pub(super) struct Held {
    /// The reply the caller holds (`Outcome::Pending`).
    outer: ReplyId,
    id: String,
    params: Value,
    grant: AgentGrant,
    /// The tab it acts on (none for a `tab.new`).
    tab: Option<TabId>,
    /// What it does to its elements; `None` for a navigation and a page's question.
    gesture: Option<Gesture>,
    refs: Vec<String>,
    /// The page's question it answers, and the origin that asks it.
    question: Option<(DialogId, WebOrigin)>,
    stage: Stage,
}

impl Held {
    pub(super) fn session(&self) -> u64 {
        self.grant.session()
    }

    /// This call's step about `ask`, for the log.
    fn step<'a>(&'a self, ask: &'a ConfirmAsk) -> ConfirmStep<'a> {
        ConfirmStep {
            outer: self.outer,
            grant: self.grant,
            tool: &self.id,
            tab: self.tab,
            ask,
        }
    }
}

#[derive(Debug, Clone)]
enum Stage {
    /// The facts are being read, for the classifier.
    Resolving,
    /// The bar shows `ask`, made from `facts`.
    Asking {
        facts: Vec<ElementFacts>,
        ask: ConfirmAsk,
    },
    /// The person allowed a high-risk ask; the app's authenticator is asked.
    Proving {
        facts: Vec<ElementFacts>,
        ask: ConfirmAsk,
    },
    /// The person allowed; the facts are read again and must equal `facts` (`ask`: what the
    /// person was shown, for the log).
    Rechecking {
        facts: Vec<ElementFacts>,
        ask: ConfirmAsk,
    },
}

/// What a call would do, as far as consequences go.
enum Plan {
    Nothing,
    Elements {
        tab: TabId,
        refs: Vec<String>,
        gesture: Gesture,
    },
    Open {
        tab: Option<TabId>,
        url: SiteUrl,
    },
    /// OK to whatever the page asks on `tab`.
    Accept {
        tab: TabId,
    },
}

/// What the chord `keys` of an `agent.act` press (`"Enter"`, `"Shift+Enter"`, `"a"`) does to the
/// element it is pressed on; `None` for a key that only moves or closes (Tab, Escape, an arrow).
fn press_gesture(keys: &str) -> Option<Gesture> {
    // The last part names the key, as the page's script and the engines read it.
    let key = keys.split('+').rfind(|k| !k.is_empty()).unwrap_or(keys);
    let is = |name: &str| key.eq_ignore_ascii_case(name);
    if is("enter") || is("return") || is("numpadenter") {
        Some(Gesture::Enter)
    } else if is("space") || is("spacebar") || key == " " {
        Some(Gesture::Space)
    } else if key.chars().count() == 1 || is("backspace") || is("delete") {
        Some(Gesture::Key)
    } else {
        None
    }
}

pub(super) fn tab_param(params: &Value) -> Option<TabId> {
    params
        .get("id")
        .cloned()
        .and_then(|v| serde_json::from_value::<TabId>(v).ok())
}

/// The value the call `params` gives its element `i`: an act's own, or a form field's. Only judged,
/// never shown.
fn value_of(params: &Value, i: usize) -> &str {
    params
        .get("fields")
        .and_then(|fields| fields.get(i))
        .unwrap_or(params)
        .get("value")
        .and_then(Value::as_str)
        .unwrap_or_default()
}

/// What the call `id` with `params` would do (see the module docs).
fn plan(id: &str, params: &Value) -> Plan {
    let text = |key: &str| params.get(key).and_then(Value::as_str);
    match id {
        "agent.act" => {
            let framed = text("ref_id").is_some_and(|r| r.contains(':'));
            let gesture = match (text("action"), text("keys")) {
                (Some("click" | "dblclick"), _) => Some(Gesture::Click),
                (Some("check"), _) => Some(Gesture::Tick),
                (Some("press"), Some(keys)) => press_gesture(keys),
                (Some("fill"), _) => Some(Gesture::Type),
                (Some("select"), _) => Some(Gesture::Pick),
                _ => None,
            }
            .or(framed.then_some(Gesture::Look));
            match (tab_param(params), text("ref_id"), gesture) {
                (Some(tab), Some(r), Some(gesture)) => Plan::Elements {
                    tab,
                    refs: vec![r.to_owned()],
                    gesture,
                },
                _ => Plan::Nothing,
            }
        }
        "agent.fillForm" => {
            let refs: Vec<String> = params
                .get("fields")
                .and_then(Value::as_array)
                .map(|fields| {
                    fields
                        .iter()
                        .filter_map(|f| f.get("ref_id").and_then(Value::as_str))
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            match tab_param(params) {
                Some(tab) if !refs.is_empty() => Plan::Elements {
                    tab,
                    refs,
                    gesture: Gesture::Type,
                },
                _ => Plan::Nothing,
            }
        }
        // The address as the command will load it (checked, click IDs out); one the command
        // refuses is never held.
        "tab.navigate" | "tab.new" => match text("url").map(crate::cmds::clean_url) {
            Some(Ok(url)) => Plan::Open {
                tab: (id == "tab.navigate").then(|| tab_param(params)).flatten(),
                url,
            },
            _ => Plan::Nothing,
        },
        // An answer the command refuses for its length is never held.
        "agent.handleDialog" => match (tab_param(params), params.get("accept")) {
            (Some(tab), Some(Value::Bool(true)))
                if text("text").is_none_or(|t| t.len() <= MAX_ANSWER) =>
            {
                Plan::Accept { tab }
            }
            _ => Plan::Nothing,
        },
        _ => Plan::Nothing,
    }
}

impl Engine {
    /// The session `grant`'s exfiltration budget and the origins the person granted it (ADR-011).
    fn budget_of(&self, grant: &AgentGrant) -> (DataBudget, BTreeSet<WebOrigin>) {
        self.agent_origins
            .get(&grant.session())
            .map(|o| (o.budget().clone(), o.granted()))
            .unwrap_or_default()
    }

    /// Does the session `grant` have Full access (ADR-015)?
    fn full(&self, grant: &AgentGrant) -> bool {
        self.agent_origins
            .get(&grant.session())
            .is_some_and(crate::agent_access::SessionOrigins::full)
    }

    /// The kind of high-risk site `origin` is, when the session `grant` has Full access and the
    /// person has not allowed it that site yet (ADR-015).
    fn unproved(&self, grant: &AgentGrant, origin: &WebOrigin) -> Option<Category> {
        let held = self.agent_origins.get(&grant.session())?;
        match risk_of(origin, &self.state.settings) {
            Risk::High(c) if held.full() && !held.proved_site(origin, c) => Some(c),
            _ => None,
        }
    }

    /// ADR-015: the call `id` uses the page of a high-risk site the person has not allowed this
    /// session with Full access: held until they do. `None` when there is nothing to ask.
    fn hold_for_site(
        &mut self,
        id: &str,
        params: &Value,
        grant: AgentGrant,
        outer: Option<ReplyId>,
        web: &mut dyn WebEngine,
        host: &mut dyn Host,
    ) -> Option<Result<Outcome<Value>, EngineError>> {
        if !self.full(&grant) || !crate::agent_access::uses_page(id) {
            return None;
        }
        let tab = self.session_tab(&grant, tab_param(params).or(self.state.strip.selected)?)?;
        let (tab, origin) = (tab.id, tab.url.as_ref().and_then(SiteUrl::web_origin)?);
        self.unproved(&grant, &origin)?;
        if self.ask_waiting(grant.session()) {
            return Some(Err(ask_waiting_error()));
        }
        let outer = outer.unwrap_or_else(|| self.state.ids.next_reply());
        let held = Held {
            outer,
            id: id.to_owned(),
            params: params.clone(),
            grant,
            tab: Some(tab),
            gesture: None,
            refs: Vec::new(),
            question: None,
            stage: Stage::Resolving,
        };
        self.ask(held, Consequence::Site, None, Vec::new(), web, host);
        Some(Ok(Outcome::Pending(outer)))
    }

    /// The person allowed `held` the high-risk site it asked for (ADR-015): the site is open to the
    /// session, and the call is judged from the start, as if it came now.
    fn site_allowed(
        &mut self,
        held: Held,
        ask: &ConfirmAsk,
        web: &mut dyn WebEngine,
        host: &mut dyn Host,
    ) {
        if let Some(origin) = &ask.origin
            && let Some(category) = self.unproved(&held.grant, origin)
            && let Some(origins) = self.agent_origins.get_mut(&held.session())
        {
            origins.prove_site(origin, category);
        }
        match self.hold(
            &held.id,
            &held.params,
            held.grant,
            Some(held.outer),
            web,
            host,
        ) {
            Some(Ok(_)) => {}
            Some(Err(refused)) => self.deliver(host, held.outer, Err(refused)),
            None => self.run_held(held, web, host),
        }
    }

    /// An address the session `grant` opens unasked is sent (ADR-011): what it carries counts
    /// against its site and the session.
    fn charge(&mut self, grant: &AgentGrant, url: &SiteUrl) {
        let (budget, granted) = self.budget_of(grant);
        if let Navigation::Pass(data) = budget.judge(url, &granted) {
            self.agent_origins
                .entry(grant.session())
                .or_default()
                .budget_mut()
                .charge(&data);
        }
    }

    /// The held call `held` the person allowed, about `ask`, is sent now: an address carrying data
    /// starts its site's total again at 0 (ADR-011).
    fn allowed_out(&mut self, held: &Held, ask: &ConfirmAsk) {
        if let Consequence::Exfiltration { site, .. } = &ask.consequence
            && let Some(origins) = self.agent_origins.get_mut(&held.session())
        {
            origins.budget_mut().allowed(site);
        }
    }

    /// Does the session `session` have an ask waiting for the person: an origin prompt, or a held
    /// call whose bar (or Touch ID sheet) shows (ADR-011 decision 2)?
    pub(super) fn ask_waiting(&self, session: u64) -> bool {
        self.origin_asks.values().any(|a| a.session == session)
            || self.held.values().any(|h| {
                h.session() == session
                    && matches!(h.stage, Stage::Asking { .. } | Stage::Proving { .. })
            })
    }

    /// The third gate (see the module docs): `Some(Ok(Pending))` when the call is held or its
    /// facts are being read, `Some(Err)` when it would be held while another ask of its session
    /// waits (ADR-011 decision 2), `None` when it runs now. A call the command itself would refuse
    /// (no such tab for the session, no view, a bad ref) is not held: it runs, and is refused. An
    /// address that runs now unasked is charged to the session's budget first (ADR-011).
    pub(super) fn hold_if_consequential(
        &mut self,
        id: &str,
        params: &Value,
        grant: AgentGrant,
        web: &mut dyn WebEngine,
        host: &mut dyn Host,
    ) -> Option<Result<Outcome<Value>, EngineError>> {
        self.hold(id, params, grant, None, web, host)
    }

    /// `hold_if_consequential`, for a caller that holds the reply `outer` already (`site_allowed`).
    fn hold(
        &mut self,
        id: &str,
        params: &Value,
        grant: AgentGrant,
        outer: Option<ReplyId>,
        web: &mut dyn WebEngine,
        host: &mut dyn Host,
    ) -> Option<Result<Outcome<Value>, EngineError>> {
        if let Some(held) = self.hold_for_site(id, params, grant, outer, web, host) {
            return Some(held);
        }
        let full = self.full(&grant);
        match plan(id, params) {
            Plan::Nothing => None,
            Plan::Elements { tab, refs, gesture } => {
                let t = self.session_tab(&grant, tab)?;
                if !t.life.has_view() || !refs.iter().all(|r| crate::cmds::is_valid_ref(r)) {
                    return None;
                }
                let outer = outer.unwrap_or_else(|| self.state.ids.next_reply());
                let held = Held {
                    outer,
                    id: id.to_owned(),
                    params: params.clone(),
                    grant,
                    tab: Some(tab),
                    gesture: Some(gesture),
                    refs,
                    question: None,
                    stage: Stage::Resolving,
                };
                self.read_facts(held, web, host);
                Some(Ok(Outcome::Pending(outer)))
            }
            Plan::Open { tab, url } => {
                let tab = match id {
                    "tab.navigate" => {
                        let named = tab.or(self.state.strip.selected)?;
                        Some(self.session_tab(&grant, named)?.id)
                    }
                    _ => None,
                };
                if url.has_credentials() {
                    return Some(Err(userinfo_error()));
                }
                if full {
                    return None;
                }
                let (budget, granted) = self.budget_of(&grant);
                let consequence = match budget.judge(&url, &granted) {
                    Navigation::Free => return None,
                    Navigation::Pass(_) => {
                        self.charge(&grant, &url);
                        return None;
                    }
                    Navigation::Hold(c) => c,
                };
                if self.ask_waiting(grant.session()) {
                    return Some(Err(ask_waiting_error()));
                }
                let outer = outer.unwrap_or_else(|| self.state.ids.next_reply());
                let held = Held {
                    outer,
                    id: id.to_owned(),
                    params: params.clone(),
                    grant,
                    tab,
                    gesture: None,
                    refs: Vec::new(),
                    question: None,
                    stage: Stage::Resolving,
                };
                self.ask(held, consequence, None, Vec::new(), web, host);
                Some(Ok(Outcome::Pending(outer)))
            }
            Plan::Accept { tab } => {
                let dialog = self.session_tab(&grant, tab)?.dialogs.first()?;
                let consequence = match &dialog.kind {
                    DialogKind::Confirm { message } => Consequence::Answer {
                        message: message.clone(),
                        with: AnswerWith::Nothing,
                    },
                    DialogKind::Prompt { message, default } => Consequence::Answer {
                        message: message.clone(),
                        with: match params.get("text") {
                            None | Some(Value::Null) => AnswerWith::PagesText(default.clone()),
                            Some(_) => AnswerWith::AgentsText,
                        },
                    },
                    _ => return None,
                };
                let id_shown = dialog.id;
                let Some(origin) = dialog.origin.web_origin() else {
                    return Some(Err(EngineError::new(
                        ErrorCode::Unavailable,
                        crate::cmds::AGENT_FRAME_NO_ORIGIN,
                    )));
                };
                if !self.may_act_on(&grant, &origin) {
                    return Some(Err(EngineError::new(
                        ErrorCode::Unavailable,
                        crate::cmds::frame_needs_grant(&origin),
                    )));
                }
                let consequence = if self.unproved(&grant, &origin).is_some() {
                    Consequence::Site
                } else if full && !asks_for_money(&consequence) {
                    return None;
                } else {
                    consequence
                };
                if self.ask_waiting(grant.session()) {
                    return Some(Err(ask_waiting_error()));
                }
                let outer = outer.unwrap_or_else(|| self.state.ids.next_reply());
                let held = Held {
                    outer,
                    id: id.to_owned(),
                    params: params.clone(),
                    grant,
                    tab: Some(tab),
                    gesture: None,
                    refs: Vec::new(),
                    question: Some((id_shown, origin)),
                    stage: Stage::Resolving,
                };
                self.ask(held, consequence, None, Vec::new(), web, host);
                Some(Ok(Outcome::Pending(outer)))
            }
        }
    }

    /// Reads the facts of `held`'s elements (a stage of its own: `Wait::AgentFacts` and its timer).
    fn read_facts(&mut self, held: Held, web: &mut dyn WebEngine, host: &mut dyn Host) {
        let Some(tab) = held.tab else {
            self.deliver(
                host,
                held.outer,
                Err(EngineError::new(
                    ErrorCode::Internal,
                    "a held call with no tab",
                )),
            );
            return;
        };
        // The person allowed it after the page asked something: it is not made behind the question.
        if self.page_asks(tab) {
            self.deliver(host, held.outer, Err(super::question_waits()));
            return;
        }
        let reply = self.state.ids.next_reply();
        let refs = held.refs.clone();
        self.waits.insert(reply, Wait::AgentFacts { tab });
        self.relay.insert(reply, held.outer);
        self.held.insert(reply, held);
        self.run_effect(
            &Effect::AgentElementFacts {
                tab,
                refs,
                reply,
                max_units: crate::cmds::MAX_SNAPSHOT_EVAL_UNITS,
            },
            web,
            host,
        );
        self.run_effect(
            &Effect::Timer {
                after_ms: crate::cmds::ACT_TIMEOUT_MS,
                reply,
            },
            web,
            host,
        );
    }

    /// Holds `held` for the person: the bar's ask and its timer (`Wait::AgentConfirm`).
    fn ask(
        &mut self,
        mut held: Held,
        consequence: Consequence,
        about: Option<(ElementFacts, usize)>,
        facts: Vec<ElementFacts>,
        web: &mut dyn WebEngine,
        host: &mut dyn Host,
    ) {
        let tab = held
            .tab
            .and_then(|t| self.state.strip_holding(t).and_then(|s| s.get(t)));
        let of_tab = tab
            .and_then(|t| t.url.as_ref())
            .and_then(SiteUrl::web_origin);
        // In a frame of another site, that site is where it happens.
        let origin = about
            .as_ref()
            .and_then(|(f, _)| f.web_origin().ok().flatten())
            .or_else(|| held.question.as_ref().map(|(_, asks)| asks.clone()))
            .or_else(|| of_tab.clone());
        let title = tab.map(|t| t.label().to_owned()).unwrap_or_default();
        // The page's site, and for data carried out, where it goes: either one high-risk is.
        let settings = &self.state.settings;
        let mut risk = origin
            .as_ref()
            .map_or(Risk::Normal, |o| risk_of(o, settings));
        // A frame does not make the page around it any less of a bank's.
        if let Some(o) = &of_tab {
            risk = risk.or(risk_of(o, settings));
        }
        if let Consequence::Exfiltration { to, .. } = &consequence {
            risk = risk.or(risk_of(to, settings));
        }
        let ask = ConfirmAsk::new(consequence, origin, about.as_ref().map(|(f, _)| f))
            .and_more(about.as_ref().map_or(0, |(_, more)| *more))
            .with_risk(risk);
        let reply = self.state.ids.next_reply();
        let session = held.session();
        held.stage = Stage::Asking {
            facts,
            ask: ask.clone(),
        };
        let tab = held.tab;
        self.waits.insert(reply, Wait::AgentConfirm { session });
        self.relay.insert(reply, held.outer);
        self.held.insert(reply, held);
        self.run_effect(
            &Effect::AskAgentConfirm {
                reply,
                session,
                tab,
                title,
                ask,
            },
            web,
            host,
        );
        self.run_effect(
            &Effect::Timer {
                after_ms: crate::cmds::AGENT_CONFIRM_ASK_MS,
                reply,
            },
            web,
            host,
        );
    }

    /// Did the person let the session `grant` act on `origin`?
    fn may_act_on(&self, grant: &AgentGrant, origin: &WebOrigin) -> bool {
        self.agent_origins
            .get(&grant.session())
            .cloned()
            .unwrap_or_default()
            .allows(grant.mode(), origin, crate::agent_access::OriginLevel::Act)
    }

    /// Is the page's question `held` answers still the one that waits on its tab?
    fn still_asked(&self, held: &Held) -> bool {
        held.question.as_ref().is_none_or(|(shown, _)| {
            held.tab
                .and_then(|t| self.session_tab(&held.grant, t))
                .and_then(|t| t.dialogs.first())
                .is_some_and(|d| d.id == *shown)
        })
    }

    /// May `held` act in the documents its elements are in? The tab's own origin was checked by
    /// `check_origin`; a frame's is known only from the facts. One the session holds no grant for is
    /// refused, and so is a frame that will not say, or has none (a sandboxed one).
    fn frame_allowed(&self, held: &Held, facts: &[ElementFacts]) -> Result<(), EngineError> {
        let refuse = |why: String| Err(EngineError::new(ErrorCode::Unavailable, why));
        for (r, f) in held.refs.iter().zip(facts) {
            let origin = match f.web_origin() {
                Ok(Some(origin)) => origin,
                Ok(None) if !r.contains(':') => continue,
                Ok(None) | Err(_) => return refuse(crate::cmds::AGENT_FRAME_NO_ORIGIN.to_owned()),
            };
            if !self.may_act_on(&held.grant, &origin) {
                return refuse(crate::cmds::frame_needs_grant(&origin));
            }
        }
        Ok(())
    }

    /// The page answered a facts stage `reply` with `value` (see the module docs).
    pub(super) fn facts_arrived(
        &mut self,
        reply: ReplyId,
        value: Result<String, String>,
        web: &mut dyn WebEngine,
        host: &mut dyn Host,
    ) {
        let Some(held) = self.held.remove(&reply) else {
            return;
        };
        self.relay.remove(&reply);
        let read = value
            .map_err(|e| EngineError::new(ErrorCode::WebEngine, e))
            .and_then(|raw| crate::cmds::parse_agent_facts_payload(&raw, held.refs.len()));
        match held.stage.clone() {
            Stage::Resolving => {
                let facts = match read {
                    Ok(facts) => facts,
                    Err(e) => {
                        let e = match held.tab {
                            Some(tab) => self.with_stale_reason(tab, Err(e)),
                            None => Err(e),
                        };
                        return self.deliver(host, held.outer, e);
                    }
                };
                let Some(gesture) = held.gesture else {
                    return self.run_held(held, web, host);
                };
                if let Err(refused) = self.frame_allowed(&held, &facts) {
                    self.audit_decision(held.outer, Decision::Refused);
                    return self.deliver(host, held.outer, Err(refused));
                }
                // ADR-012: a link to an address with a user name is never followed for an agent.
                // Any gesture on a link may follow it: Enter and Space as much as a click.
                let follows = gesture != Gesture::Look;
                if follows
                    && facts
                        .iter()
                        .filter_map(ElementFacts::link_target)
                        .any(|url| url.has_credentials())
                {
                    self.audit_decision(held.outer, Decision::Refused);
                    return self.deliver(host, held.outer, Err(userinfo_error()));
                }
                // ADR-015: a frame of a bank's, an email's or a health site asks as its page would.
                let site = facts.iter().find(|f| {
                    let origin = f.web_origin().ok().flatten();
                    origin.is_some_and(|o| self.unproved(&held.grant, &o).is_some())
                });
                if let Some(about) = site.cloned() {
                    if self.ask_waiting(held.session()) {
                        self.audit_decision(held.outer, Decision::Refused);
                        return self.deliver(host, held.outer, Err(ask_waiting_error()));
                    }
                    let about = Some((about, 0));
                    return self.ask(held, Consequence::Site, about, facts, web, host);
                }
                let full = self.full(&held.grant);
                let page = held
                    .tab
                    .and_then(|t| self.session_tab(&held.grant, t))
                    .and_then(|t| t.url.clone());
                let (budget, granted) = self.budget_of(&held.grant);
                let mut found: Vec<(Consequence, ElementFacts)> = facts
                    .iter()
                    .enumerate()
                    .filter_map(|(i, f)| {
                        classify_element(gesture, f, &budget, &granted)
                            .and_then(|c| {
                                if full {
                                    under_full_access(c, f, page.as_ref())
                                } else {
                                    Some(c)
                                }
                            })
                            .or_else(|| {
                                // `fillForm` chooses in a combobox and types in the rest.
                                let picks = gesture == Gesture::Pick
                                    || (held.id == "agent.fillForm" && f.role == "combobox");
                                let value = value_of(&held.params, i);
                                (picks && (!full || money_word(value)))
                                    .then(|| classify_pick(f, value))
                                    .flatten()
                            })
                            .map(|c| (c, f.clone()))
                    })
                    .collect();
                // One **Allow** is for the one thing the bar names: a call that would do two
                // different things (a password, and a submit) is not asked as the first of them.
                if found
                    .first()
                    .is_some_and(|(first, _)| found.iter().any(|(c, _)| c != first))
                {
                    self.audit_decision(held.outer, Decision::Refused);
                    return self.deliver(
                        host,
                        held.outer,
                        Err(EngineError::new(
                            ErrorCode::Unavailable,
                            crate::cmds::AGENT_ONE_ASK_PER_CALL,
                        )),
                    );
                }
                let more = found.len().saturating_sub(1);
                found.truncate(1);
                match found.pop() {
                    None => {
                        // A link it follows unasked is an address sent (ADR-011).
                        if follows && !full {
                            for url in facts.iter().filter_map(ElementFacts::link_target) {
                                self.charge(&held.grant, &url);
                            }
                        }
                        self.run_held(held, web, host);
                    }
                    Some(_) if self.ask_waiting(held.session()) => {
                        // ADR-011 decision 2: one ask at a time per session.
                        self.audit_decision(held.outer, Decision::Refused);
                        self.deliver(host, held.outer, Err(ask_waiting_error()));
                    }
                    Some((consequence, about)) => {
                        self.ask(held, consequence, Some((about, more)), facts, web, host);
                    }
                }
            }
            Stage::Rechecking { facts: shown, ask } => {
                let note = recheck_note(&shown, &read);
                self.note_agent(note);
                match read {
                    Ok(now) if now == shown => {
                        self.allowed_out(&held, &ask);
                        self.run_held(held, web, host);
                    }
                    _ => self.page_changed(&held, &ask, host),
                }
            }
            Stage::Asking { .. } | Stage::Proving { .. } => self.deliver(
                host,
                held.outer,
                Err(EngineError::new(
                    ErrorCode::Internal,
                    "element facts for a call that waits for the person",
                )),
            ),
        }
    }

    /// What `held` acts on is not what the person was shown any more: it does not run.
    fn page_changed(&mut self, held: &Held, ask: &ConfirmAsk, host: &mut dyn Host) {
        self.audit_confirm(held.step(ask), ConfirmOutcome::PageChanged, host);
        self.deliver(
            host,
            held.outer,
            Err(EngineError::new(
                ErrorCode::Unavailable,
                crate::cmds::AGENT_CONFIRM_PAGE_CHANGED,
            )),
        );
    }

    /// The person answered the held call of the bar's ask `reply` (only the bar's click sends
    /// it): declined, or allowed once (the facts are read again first).
    pub(super) fn confirm_decided(
        &mut self,
        reply: ReplyId,
        allowed: bool,
        web: &mut dyn WebEngine,
        host: &mut dyn Host,
    ) {
        let Some(held) = self.held.remove(&reply) else {
            return;
        };
        self.relay.remove(&reply);
        let Stage::Asking { facts, ask } = held.stage.clone() else {
            return self.deliver(
                host,
                held.outer,
                Err(EngineError::new(
                    ErrorCode::Internal,
                    "an answer for a call that was not asked",
                )),
            );
        };
        if !allowed {
            self.audit_confirm(held.step(&ask), ConfirmOutcome::Declined, host);
            return self.deliver(host, held.outer, Err(declined(&ask)));
        }
        self.audit_confirm(held.step(&ask), ConfirmOutcome::Allowed, host);
        if matches!(ask.risk, Risk::High(_)) {
            return self.prove(held, facts, ask, web, host);
        }
        self.go_on(held, facts, ask, web, host);
    }

    /// Allowed (and proved, on a high-risk site): a navigation runs; so does the answer to a
    /// question that still waits; an element is read again
    /// first, and runs only if it is what the person was shown.
    fn go_on(
        &mut self,
        mut held: Held,
        facts: Vec<ElementFacts>,
        ask: ConfirmAsk,
        web: &mut dyn WebEngine,
        host: &mut dyn Host,
    ) {
        if !self.still_asked(&held) {
            return self.page_changed(&held, &ask, host);
        }
        if ask.consequence == Consequence::Site {
            return self.site_allowed(held, &ask, web, host);
        }
        if held.gesture.is_none() {
            self.allowed_out(&held, &ask);
            return self.run_held(held, web, host);
        }
        held.stage = Stage::Rechecking { facts, ask };
        self.read_facts(held, web, host);
    }

    /// The person allowed a high-risk ask: the app's authenticator is asked (a stage of its own:
    /// `Wait::AgentProve` and its timer).
    fn prove(
        &mut self,
        mut held: Held,
        facts: Vec<ElementFacts>,
        ask: ConfirmAsk,
        web: &mut dyn WebEngine,
        host: &mut dyn Host,
    ) {
        let reply = self.state.ids.next_reply();
        let session = held.session();
        held.stage = Stage::Proving {
            facts,
            ask: ask.clone(),
        };
        self.waits.insert(reply, Wait::AgentProve { session });
        self.relay.insert(reply, held.outer);
        self.held.insert(reply, held);
        self.run_effect(
            &Effect::ProveAgentConfirm {
                reply,
                session,
                ask,
            },
            web,
            host,
        );
        self.run_effect(
            &Effect::Timer {
                after_ms: crate::cmds::AGENT_CONFIRM_ASK_MS,
                reply,
            },
            web,
            host,
        );
    }

    /// The app's authenticator answered the high-risk held call of `reply` (only its own callback
    /// sends it): `Allowed` goes on as **Allow once** does; anything else declines it.
    pub(super) fn confirm_proved(
        &mut self,
        reply: ReplyId,
        proof: Proof,
        web: &mut dyn WebEngine,
        host: &mut dyn Host,
    ) {
        let Some(held) = self.held.remove(&reply) else {
            return;
        };
        self.relay.remove(&reply);
        let Stage::Proving { facts, ask } = held.stage.clone() else {
            return self.deliver(
                host,
                held.outer,
                Err(EngineError::new(
                    ErrorCode::Internal,
                    "a proof for a call that was not being proved",
                )),
            );
        };
        match proof {
            Proof::Allowed => {
                self.audit_confirm(held.step(&ask), ConfirmOutcome::TouchIdAllowed, host);
                self.go_on(held, facts, ask, web, host);
            }
            Proof::Denied => {
                self.audit_confirm(held.step(&ask), ConfirmOutcome::TouchIdDeclined, host);
                self.deliver(host, held.outer, Err(declined(&ask)));
            }
            Proof::NotPossible => {
                self.audit_confirm(held.step(&ask), ConfirmOutcome::CantAsk, host);
                self.deliver(host, held.outer, Err(cant_prove(&ask)));
            }
        }
    }

    /// Nobody answered the bar (or the Touch ID sheet) of `reply` in time: the log says so.
    pub(super) fn confirm_timed_out(&mut self, reply: ReplyId, host: &mut dyn Host) {
        let Some(held) = self.held.get(&reply).cloned() else {
            return;
        };
        if let Stage::Asking { ask, .. } | Stage::Proving { ask, .. } = &held.stage {
            self.audit_confirm(held.step(ask), ConfirmOutcome::TimedOut, host);
        }
    }

    /// Every call still held (a profile switch): `stopped` in the log.
    pub(super) fn held_calls_stopped(&mut self) {
        let outers: Vec<ReplyId> = self.held.values().map(|h| h.outer).collect();
        for outer in outers {
            self.audit_decision(outer, Decision::Stopped);
        }
    }

    /// Why the held call of the bar's ask `reply` is declined (Deny, Esc, its timer).
    pub(super) fn confirm_declined(&self, reply: ReplyId) -> EngineError {
        match self.held.get(&reply).map(|h| &h.stage) {
            Some(Stage::Asking { ask, .. } | Stage::Proving { ask, .. }) => declined(ask),
            _ => EngineError::new(ErrorCode::Unavailable, crate::cmds::AGENT_CONFIRM_DECLINED),
        }
    }

    /// Runs the held call now, past this gate (`confirmed`), and gives its answer to the caller:
    /// at once, or, when it waits on the page, when that answers (`relay`).
    fn run_held(&mut self, held: Held, web: &mut dyn WebEngine, host: &mut dyn Host) {
        let call = Call::script_for_agent(held.grant);
        match self.run_command_as(&held.id, held.params, call, true, web, host) {
            Ok(Outcome::Ready(v)) => self.deliver(host, held.outer, Ok(v)),
            Ok(Outcome::Pending(inner)) => {
                self.relay.insert(inner, held.outer);
            }
            Err(e) => self.deliver(host, held.outer, Err(e)),
        }
    }

    /// The session `session` ended: each call of it still held (its facts being read, or the bar
    /// showing) is answered "session ended". One already running is stopped by `stop_running_of`.
    pub(super) fn end_held_of(&mut self, session: u64, host: &mut dyn Host) {
        let doomed: Vec<ReplyId> = self
            .held
            .iter()
            .filter(|(_, h)| h.session() == session)
            .map(|(r, _)| *r)
            .collect();
        for reply in doomed {
            self.waits.remove(&reply);
            if let Some(outer) = self.held.get(&reply).map(|h| h.outer) {
                self.audit_decision(outer, Decision::Stopped);
            }
            self.deliver(
                host,
                reply,
                Err(EngineError::new(
                    ErrorCode::Unavailable,
                    crate::cmds::AGENT_CONFIRM_SESSION_ENDED,
                )),
            );
        }
    }
}

/// Does the page's question `consequence` speak of money (ADR-015)?
fn asks_for_money(consequence: &Consequence) -> bool {
    matches!(consequence, Consequence::Answer { message, .. } if money_word(message))
}

/// The longest error text a recheck note keeps, in characters.
const MAX_NOTE_ERROR_CHARS: usize = 160;

/// What the app's log says of a recheck after **Allow** (ADR-010 decision 5): the element is
/// unchanged and the call runs, the read failed (its code and the start of its message), or the
/// element differs in which fields. Field names only, never a value; the facts never hold a typed
/// value anyway.
fn recheck_note(shown: &[ElementFacts], read: &Result<Vec<ElementFacts>, EngineError>) -> String {
    let what = match read {
        Ok(now) if now.as_slice() == shown => "the element is unchanged; the call runs".to_owned(),
        Ok(now) if now.len() != shown.len() => format!(
            "the page changed: {} elements read for {} shown",
            now.len(),
            shown.len()
        ),
        Ok(now) => {
            let mut fields: Vec<&'static str> = Vec::new();
            for (a, b) in shown.iter().zip(now) {
                for field in a.differs_in(b) {
                    if !fields.contains(&field) {
                        fields.push(field);
                    }
                }
            }
            format!(
                "the page changed: the element differs in {}",
                fields.join(", ")
            )
        }
        Err(e) => {
            let message: String = e.message.chars().take(MAX_NOTE_ERROR_CHARS).collect();
            format!("the read failed: {}: {message}", e.code.as_str())
        }
    };
    format!("agent held call recheck: {what}")
}

/// "this site needs Touch ID, Windows Hello or your password, and this computer can't ask: submit a form on
/// https://bank.example".
fn cant_prove(ask: &ConfirmAsk) -> EngineError {
    EngineError::new(
        ErrorCode::Unavailable,
        format!(
            "{}: {}",
            crate::cmds::AGENT_CONFIRM_CANT_PROVE,
            ask.summary()
        ),
    )
}

/// "an ask from this session is already waiting" (ADR-011 decision 2).
/// ADR-012: an address with a user name or a password is never opened for an agent session.
fn userinfo_error() -> EngineError {
    EngineError::new(ErrorCode::Unavailable, crate::cmds::AGENT_ADDRESS_USERINFO)
}

fn ask_waiting_error() -> EngineError {
    EngineError::new(ErrorCode::Unavailable, crate::cmds::AGENT_ASK_WAITING)
}

/// "the person declined: submit a form on https://shop.example".
fn declined(ask: &ConfirmAsk) -> EngineError {
    EngineError::new(
        ErrorCode::Unavailable,
        format!("{}: {}", crate::cmds::AGENT_CONFIRM_DECLINED, ask.summary()),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// The frame the facts are read in: one child frame when every ref is in it, else the main
    /// frame (where a child's ref is stale, never another element's facts).
    #[test]
    fn the_facts_are_read_in_the_frame_of_the_refs() {
        let refs = |r: &[&str]| r.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        assert_eq!(crate::cmds::facts_frame(&refs(&["e1", "e2"])), None);
        assert_eq!(
            crate::cmds::facts_frame(&refs(&["f2:e1", "f2:e9"])),
            Some("f2")
        );
        assert_eq!(crate::cmds::facts_frame(&refs(&["f2:e1", "e9"])), None);
        assert_eq!(crate::cmds::facts_frame(&refs(&["f2:e1", "f3:e9"])), None);
        assert_eq!(crate::cmds::facts_frame(&[]), None);
        // The script gets the refs as JSON data, never spliced into its code.
        let script = crate::cmds::agent_facts_script(&refs(&["e1", "\");alert(1);//"]));
        assert!(
            script.contains(r#"{"refs":["e1","\");alert(1);//"]}"#),
            "{script}"
        );
    }

    /// What the script answers: one fact per ref, tidied; a stale ref is `NotFound`; anything
    /// else that is not one fact per ref is an error.
    #[test]
    fn the_facts_answer_is_one_tidy_fact_per_ref_or_an_error() {
        let one = json!({ "facts": [{ "ref": "e1", "tag": "BUTTON", "type": "", "name": "  Pay\n now " }] });
        let got = crate::cmds::parse_agent_facts_payload(&one.to_string(), 1).unwrap();
        assert_eq!(
            (got[0].tag.as_str(), got[0].name.as_str()),
            ("button", "Pay now")
        );
        let err = crate::cmds::parse_agent_facts_payload(&one.to_string(), 2).unwrap_err();
        assert_eq!(err.code, ErrorCode::WebEngine);
        let stale = json!({ "error": "stale-ref: take a new snapshot" }).to_string();
        assert_eq!(
            crate::cmds::parse_agent_facts_payload(&stale, 1)
                .unwrap_err()
                .code,
            ErrorCode::NotFound
        );
        let frame = json!({ "error": "frame-not-found: unknown frame" }).to_string();
        assert_eq!(
            crate::cmds::parse_agent_facts_payload(&frame, 1)
                .unwrap_err()
                .code,
            ErrorCode::NotFound
        );
        assert!(crate::cmds::parse_agent_facts_payload("nonsense", 1).is_err());
    }

    /// The recheck's log line tells the cases apart, by field names and error codes only.
    #[test]
    fn the_recheck_note_names_the_outcome_without_values() {
        let shown = vec![ElementFacts {
            tag: "button".to_owned(),
            name: "Place order".to_owned(),
            ..ElementFacts::default()
        }];
        assert_eq!(
            recheck_note(&shown, &Ok(shown.clone())),
            "agent held call recheck: the element is unchanged; the call runs"
        );
        let mut renamed = shown.clone();
        renamed[0].name = "Place order now".to_owned();
        let note = recheck_note(&shown, &Ok(renamed));
        assert_eq!(
            note,
            "agent held call recheck: the page changed: the element differs in name"
        );
        assert!(!note.contains("Place order now"));
        assert_eq!(
            recheck_note(&shown, &Ok(Vec::new())),
            "agent held call recheck: the page changed: 0 elements read for 1 shown"
        );
        let stale = EngineError::new(ErrorCode::NotFound, crate::cmds::STALE_REF_MESSAGE);
        assert_eq!(
            recheck_note(&shown, &Err(stale)),
            "agent held call recheck: the read failed: not-found: stale-ref: take a new snapshot"
        );
        let long = EngineError::new(ErrorCode::WebEngine, "x".repeat(1_000));
        assert!(recheck_note(&shown, &Err(long)).len() < 260);
    }

    #[test]
    fn the_plan_names_what_each_call_would_do() {
        let elements = |id: &str, p: Value| match plan(id, &p) {
            Plan::Elements { refs, gesture, .. } => Some((refs, gesture)),
            _ => None,
        };
        let act = |action: &str, keys: Option<&str>| {
            elements(
                "agent.act",
                json!({ "id": 1, "ref_id": "e2", "action": action, "keys": keys }),
            )
            .map(|(_, g)| g)
        };
        assert_eq!(act("click", None), Some(Gesture::Click));
        assert_eq!(act("dblclick", None), Some(Gesture::Click));
        assert_eq!(act("fill", None), Some(Gesture::Type));
        assert_eq!(act("press", Some("Enter")), Some(Gesture::Enter));
        assert_eq!(act("press", Some("Shift+enter")), Some(Gesture::Enter));
        for enter in ["return", "Ctrl+Enter", "NumpadEnter"] {
            assert_eq!(act("press", Some(enter)), Some(Gesture::Enter), "{enter}");
        }
        for space in ["Space", " ", "Shift+space"] {
            assert_eq!(act("press", Some(space)), Some(Gesture::Space), "{space:?}");
        }
        for key in ["a", "7", "Shift+A", "Backspace", "Delete", "\u{0e01}", "+"] {
            assert_eq!(act("press", Some(key)), Some(Gesture::Key), "{key}");
        }
        assert_eq!(act("check", None), Some(Gesture::Tick));
        for moves in ["Tab", "Escape", "ArrowDown", "PageUp", "Home"] {
            assert_eq!(act("press", Some(moves)), None, "{moves}");
        }
        assert_eq!(act("select", None), Some(Gesture::Pick));
        for never in ["hover", "scroll", "focus"] {
            assert_eq!(act(never, None), None, "{never}");
        }
        assert_eq!(
            elements(
                "agent.fillForm",
                json!({ "id": 1, "fields": [{ "ref_id": "e1", "value": "a" }, { "ref_id": "f1:e2", "value": "b" }] })
            ),
            Some((vec!["e1".to_owned(), "f1:e2".to_owned()], Gesture::Type))
        );
        assert!(matches!(
            plan(
                "tab.navigate",
                &json!({ "id": 3, "url": "https://a.example/?q=1" })
            ),
            Plan::Open {
                tab: Some(TabId(3)),
                ..
            }
        ));
        assert!(matches!(
            plan("tab.new", &json!({ "url": "https://a.example/" })),
            Plan::Open { tab: None, .. }
        ));
        assert!(matches!(plan("tab.new", &json!({})), Plan::Nothing));
        assert!(matches!(
            plan("tab.navigate", &json!({ "url": "javascript:alert(1)" })),
            Plan::Nothing
        ));
        // OK to a page's question is looked at; a Cancel, and what the command refuses, are not.
        let long = "x".repeat(MAX_ANSWER + 1);
        for (params, looked_at) in [
            (json!({ "id": 3, "accept": true }), true),
            (json!({ "id": 3, "accept": true, "text": "yes" }), true),
            (json!({ "id": 3, "accept": true, "text": long }), false),
            (json!({ "id": 3, "accept": false }), false),
            (json!({ "id": 3 }), false),
        ] {
            assert_eq!(
                matches!(
                    plan("agent.handleDialog", &params),
                    Plan::Accept { tab: TabId(3) }
                ),
                looked_at
            );
        }
        for never in ["agent.snapshot", "tab.close", "tab.reload"] {
            assert!(
                matches!(plan(never, &json!({ "id": 1 })), Plan::Nothing),
                "{never}"
            );
        }
    }
}
