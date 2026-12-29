//! The agent activity log's records (ADR-010 decision 8, MCP 3f), made where the decisions are.
//!
//! The engine sees every gate an agent call passes, so it writes the records: it hands each one to
//! the app through `Host::activity` (a port, like `persist`; the app writes the file). Only a
//! session the person approved is recorded: on the real profile, and in a test world when the
//! session was approved through the sheet. A plain script call, and a test world's session that
//! needed no person, are never recorded, so a default install never makes the file (R6).
//!
//! - **`began`**, when the person approves (`AgentSessionDecided`): the client and its version (from
//!   the `AskAgentSession` the sheet showed), the mode, Allow once, the scope's space names and the
//!   peer's signature sentence (never its path or pid).
//! - **`call`**, for each call the session makes through `Engine::execute`: the tool, the tab and
//!   its origin (only an http(s) page of a tab the session may see, so never a private tab and never
//!   `emblem://`), the arguments' allow-list summary (`agent_activity::call_args`), and, once its
//!   answer goes, the decision, the error code and the answer's size. A call a gate refuses (its
//!   mode, its origin grant, Agent access off) is `refused`; a held call is `approved`, `declined`,
//!   or `stopped` (the session ended first); every other call is `auto`. An answer that comes later
//!   (the page's) finishes the record when `Engine::deliver` gives it to the caller.
//! - **`origin`**, when an origin ask is answered (granted, denied, or no answer in time).
//! - **`confirm`**, for each step of a held call: the bar's answer, Touch ID's, no answer in time,
//!   and the page changed after **Allow**.
//! - **`ended`**, once, with why.
//!
//! Every record is stamped with the engine's clock when it is made. Memory is bounded: the open
//! calls and the session asks are capped, and a call whose answer never comes is written as it
//! stands when the cap pushes it out.

use std::collections::BTreeMap;

use emblem_domain::agent_activity::{
    self, ActivityKind, ActivityRecord, ConfirmOutcome, Decision, SessionEnd,
};
use emblem_domain::consequence::ConfirmAsk;
use emblem_primitives::{ReplyId, SiteUrl, TabId, WebOrigin};
use serde_json::Value;

use super::{Engine, guarded};
use crate::agent_access::{AgentGrant, OriginLevel};
use crate::command::{Call, Surface};
use crate::{EngineError, Host, Outcome};

/// The most calls whose answer the log waits for at once.
const MAX_OPEN_CALLS: usize = 1_024;

/// The most session asks the log keeps the facts of until they are decided.
const MAX_SESSION_ASKS: usize = 64;

/// Who a live session is, for its records.
#[derive(Debug, Clone)]
struct Who {
    client: String,
    mode: String,
}

/// What the approval sheet showed for an ask, kept until the person decides.
#[derive(Debug, Clone)]
struct Asked {
    client: String,
    version: String,
    peer: Option<String>,
}

/// How an answer went, for a call record.
#[derive(Debug, Clone)]
enum Answered {
    Ok(u64),
    Err(String),
}

/// The log's bookkeeping (see the module docs).
#[derive(Debug, Default)]
pub(super) struct Audit {
    /// The sessions the person approved that have not ended, by id.
    live: BTreeMap<u64, Who>,
    /// The facts of each `agent.requestSession` the sheet shows, by its reply.
    asks: BTreeMap<ReplyId, Asked>,
    /// The calls whose answer has not gone, by the reply the caller holds.
    open: BTreeMap<ReplyId, ActivityRecord>,
    /// While a recorded call runs: the answers delivered before it returned (a reply can be
    /// answered inside the call, before its `Pending` is known).
    early: Option<Vec<(ReplyId, Answered)>>,
    /// Did a gate refuse the call that runs now?
    pub(super) refused: bool,
}

/// The size of `value` as JSON, without keeping the text.
fn json_size(value: &Value) -> u64 {
    struct Count(u64);
    impl std::io::Write for Count {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0 = self
                .0
                .saturating_add(u64::try_from(buf.len()).unwrap_or(u64::MAX));
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut count = Count(0);
    let _sized = serde_json::to_writer(&mut count, value);
    count.0
}

fn answered(answer: &Result<Value, EngineError>) -> Answered {
    match answer {
        Ok(v) => Answered::Ok(json_size(v)),
        Err(e) => Answered::Err(e.code.as_str().to_owned()),
    }
}

/// The peer's signature sentence (`signed <id> team <team>`, `unsigned`), never its path or pid.
fn peer_signing(peer: Option<&Value>) -> Option<String> {
    peer.and_then(|p| p.get("signing"))
        .and_then(Value::as_str)
        .map(|s| agent_activity::short(s, agent_activity::MAX_ARG_CHARS))
}

impl Engine {
    /// Hands `record` to the app (guarded like every port call).
    fn emit(&mut self, record: ActivityRecord, host: &mut dyn Host) {
        if let Err(failed) = guarded("Host::activity", || host.activity(record)) {
            self.effect_errors.push(failed);
        }
    }

    /// A record of `event` for the live session `session`, stamped now; `None` for a session the
    /// log does not follow.
    fn record_for(&self, session: u64, event: ActivityKind) -> Option<ActivityRecord> {
        let who = self.audit.live.get(&session)?;
        Some(ActivityRecord::new(
            self.clock.now(),
            session,
            &who.client,
            &who.mode,
            event,
        ))
    }

    /// The tab `tab` and its origin, as a record names them: only a tab the session may see
    /// (never private) that shows an http(s) page.
    fn audit_tab(&self, grant: &AgentGrant, tab: TabId) -> Option<(u64, WebOrigin)> {
        let t = self.session_tab(grant, tab)?;
        let origin = t.url.as_ref().and_then(SiteUrl::web_origin)?;
        Some((tab.0, origin))
    }

    /// The `agent.requestSession` of reply `reply` is shown to the person: its facts wait for the
    /// decision.
    pub(super) fn audit_asked(
        &mut self,
        reply: ReplyId,
        client: &str,
        version: &str,
        peer: Option<&Value>,
    ) {
        if self.audit.asks.len() >= MAX_SESSION_ASKS
            && let Some(oldest) = self.audit.asks.keys().next().copied()
        {
            self.audit.asks.remove(&oldest);
        }
        self.audit.asks.insert(
            reply,
            Asked {
                client: client.to_owned(),
                version: version.to_owned(),
                peer: peer_signing(peer),
            },
        );
    }

    /// The person decided the ask `reply`: approved as `session` in `mode` with the spaces
    /// `scope` (names), `once` for **Allow once**; `None` for a denial (no session, no record).
    pub(super) fn audit_decided(
        &mut self,
        reply: ReplyId,
        approved: Option<(u64, &str, bool, bool, Vec<String>)>,
        host: &mut dyn Host,
    ) {
        let asked = self.audit.asks.remove(&reply);
        let Some((session, mode, once, full, scope)) = approved else {
            return;
        };
        let asked = asked.unwrap_or(Asked {
            client: String::new(),
            version: String::new(),
            peer: None,
        });
        self.audit.live.insert(
            session,
            Who {
                client: asked.client.clone(),
                mode: mode.to_owned(),
            },
        );
        let Some(mut record) = self.record_for(session, ActivityKind::Began) else {
            return;
        };
        let short =
            |s: &str| Value::String(agent_activity::short(s, agent_activity::MAX_ARG_CHARS));
        if !asked.version.is_empty() {
            record.args.insert(
                "version".to_owned(),
                Value::String(agent_activity::short(
                    &asked.version,
                    agent_activity::MAX_CLIENT_CHARS,
                )),
            );
        }
        record.args.insert("once".to_owned(), Value::Bool(once));
        if full {
            record.args.insert("full".to_owned(), Value::Bool(true));
        }
        record.args.insert(
            "scope".to_owned(),
            Value::Array(
                scope
                    .iter()
                    .take(agent_activity::MAX_SCOPE_NAMES)
                    .map(|n| {
                        Value::String(agent_activity::short(n, agent_activity::MAX_CLIENT_CHARS))
                    })
                    .collect(),
            ),
        );
        if let Some(peer) = &asked.peer {
            record.args.insert("peer".to_owned(), short(peer));
        }
        record.decision = Some(Decision::Approved);
        self.emit(record, host);
    }

    /// The person answered an origin ask of `session` (or nobody did in time: `granted` false).
    pub(super) fn audit_origin(
        &mut self,
        session: u64,
        origin: &WebOrigin,
        level: OriginLevel,
        granted: bool,
        host: &mut dyn Host,
    ) {
        let Some(mut record) = self.record_for(session, ActivityKind::Origin) else {
            return;
        };
        record.tool = Some("agent.requestOrigin".to_owned());
        record.origin = Some(origin.to_string());
        record
            .args
            .insert("level".to_owned(), Value::String(level.as_str().to_owned()));
        record.decision = Some(if granted {
            Decision::Approved
        } else {
            Decision::Denied
        });
        self.emit(record, host);
    }

    /// The session `session` ended for `why`: its `ended` record, once.
    pub(super) fn audit_ended(&mut self, session: u64, why: SessionEnd, host: &mut dyn Host) {
        let Some(mut record) = self.record_for(session, ActivityKind::Ended) else {
            return;
        };
        self.audit.live.remove(&session);
        record.outcome = Some(why.code().to_owned());
        self.emit(record, host);
    }

    /// Every live session ended for `why` (a profile switch).
    pub(super) fn audit_end_all(&mut self, why: SessionEnd, host: &mut dyn Host) {
        let all: Vec<u64> = self.audit.live.keys().copied().collect();
        for session in all {
            self.audit_ended(session, why, host);
        }
    }

    /// A call `id` with `params` starts: its record, for a call of a session the log follows.
    pub(super) fn audit_call_begins(
        &mut self,
        id: &str,
        params: &Value,
        call: &Call,
    ) -> Option<ActivityRecord> {
        if call.surface() != Surface::Script {
            return None;
        }
        let grant = *call.agent()?;
        let mut record = self.record_for(grant.session(), ActivityKind::Call)?;
        record.mode = grant.mode().as_str().to_owned();
        record.tool = Some(agent_activity::short(id, agent_activity::MAX_CLIENT_CHARS));
        record.args = agent_activity::call_args(id, params);
        let named = match params.get("id") {
            Some(v) => serde_json::from_value::<TabId>(v.clone()).ok(),
            None if id.starts_with("tab.") || id.starts_with("page.") => self.state.strip.selected,
            None => None,
        };
        if let Some((tab, origin)) = named.and_then(|t| self.audit_tab(&grant, t)) {
            record.tab = Some(tab);
            record.origin = Some(origin.to_string());
        }
        self.audit.refused = false;
        self.audit.early = Some(Vec::new());
        Some(record)
    }

    /// The call of `record` returned `out` (`grant` its session's): finished now, or kept until its
    /// answer goes.
    pub(super) fn audit_call_returned(
        &mut self,
        mut record: ActivityRecord,
        grant: Option<AgentGrant>,
        out: &Result<Outcome<Value>, EngineError>,
        host: &mut dyn Host,
    ) {
        let early = self.audit.early.take().unwrap_or_default();
        match out {
            Err(e) => {
                record.decision = Some(if self.audit.refused {
                    Decision::Refused
                } else {
                    Decision::Auto
                });
                record.error_code = Some(e.code.as_str().to_owned());
                self.stamp(&mut record);
                self.emit(record, host);
            }
            Ok(Outcome::Ready(v)) => {
                // `tab.new` names its tab in the answer.
                if record.tool.as_deref() == Some("tab.new")
                    && let Some(grant) = grant
                    && let Some(tab) = v
                        .get("id")
                        .cloned()
                        .and_then(|t| serde_json::from_value::<TabId>(t).ok())
                    && let Some((tab, origin)) = self.audit_tab(&grant, tab)
                {
                    record.tab = Some(tab);
                    record.origin = Some(origin.to_string());
                }
                record.decision = Some(Decision::Auto);
                record.bytes = Some(json_size(v));
                self.stamp(&mut record);
                self.emit(record, host);
            }
            Ok(Outcome::Pending(reply)) => {
                record.decision = Some(Decision::Auto);
                if let Some((_, how)) = early.into_iter().find(|(r, _)| r == reply) {
                    self.finish(record, &how, host);
                    return;
                }
                if self.audit.open.len() >= MAX_OPEN_CALLS
                    && let Some((_, oldest)) = self.audit.open.pop_first()
                {
                    self.emit(oldest, host);
                }
                self.audit.open.insert(*reply, record);
            }
        }
    }

    /// The record's time is now (when it is written).
    fn stamp(&self, record: &mut ActivityRecord) {
        record.ts = agent_activity::iso_utc(self.clock.now());
    }

    fn finish(&mut self, mut record: ActivityRecord, how: &Answered, host: &mut dyn Host) {
        match how {
            Answered::Ok(bytes) => record.bytes = Some(*bytes),
            Answered::Err(code) => record.error_code = Some(code.clone()),
        }
        self.stamp(&mut record);
        self.emit(record, host);
    }

    /// The caller's reply `reply` is answered with `answer` (`Engine::deliver`): the call it
    /// belongs to is finished.
    pub(super) fn audit_answer(
        &mut self,
        reply: ReplyId,
        answer: &Result<Value, EngineError>,
        host: &mut dyn Host,
    ) {
        if let Some(record) = self.audit.open.remove(&reply) {
            self.finish(record, &answered(answer), host);
        } else if let Some(early) = self.audit.early.as_mut() {
            early.push((reply, answered(answer)));
        }
    }

    /// The decision of the call whose caller holds `outer` is now `decision`.
    pub(super) fn audit_decision(&mut self, outer: ReplyId, decision: Decision) {
        if let Some(record) = self.audit.open.get_mut(&outer) {
            record.decision = Some(decision);
        }
    }

    /// A step of a held call of `grant` (whose caller holds `outer`, the command `tool` on tab
    /// `tab`) about `ask` went as `outcome`: its `confirm` record, and the call's decision.
    pub(super) fn audit_confirm(
        &mut self,
        step: ConfirmStep<'_>,
        outcome: ConfirmOutcome,
        host: &mut dyn Host,
    ) {
        if let Some(decision) = outcome.decision() {
            self.audit_decision(step.outer, decision);
        }
        let Some(mut record) = self.record_for(step.grant.session(), ActivityKind::Confirm) else {
            return;
        };
        record.mode = step.grant.mode().as_str().to_owned();
        record.tool = Some(agent_activity::short(
            step.tool,
            agent_activity::MAX_CLIENT_CHARS,
        ));
        if let Some((tab, _)) = step.tab.and_then(|t| self.audit_tab(&step.grant, t)) {
            record.tab = Some(tab);
        }
        record.origin = step.ask.origin.as_ref().map(ToString::to_string);
        record.args = agent_activity::confirm_args(step.ask);
        record.decision = outcome.decision();
        record.outcome = Some(outcome.code().to_owned());
        self.emit(record, host);
    }
}

/// A step of a held call, as `Engine::audit_confirm` records it.
pub(super) struct ConfirmStep<'a> {
    pub outer: ReplyId,
    pub grant: AgentGrant,
    pub tool: &'a str,
    pub tab: Option<TabId>,
    pub ask: &'a ConfirmAsk,
}
