//! The agent activity log's records (ADR-010 decision 8, MCP 3f), through `Engine::execute` and
//! `Engine::on_web_event` with the app's registry: what an approved session's calls and events
//! hand to `Host::activity`, with which decisions; that a plain call hands nothing; that no secret
//! and no private tab ever reaches a record.

use std::error::Error;
use std::sync::Arc;

use emblem_domain::agent_activity::{ActivityKind, ActivityRecord, Decision, SessionEnd};
use emblem_domain::{BrowserState, DialogKind};
use emblem_engine::agent_access::{AgentGrant, AgentMode};
use emblem_engine::{Call, Effect, Engine, EngineError, Outcome, Proof, Registry, WebEvent, cmds};
use emblem_primitives::{DialogId, ErrorCode, ReplyId, SiteUrl, SpaceId, TabId};
use emblem_testkit::{FakeClock, FakeHost, FakeWeb};
use serde_json::{Value, json};

type Res<T> = Result<T, Box<dyn Error>>;

struct World {
    engine: Engine,
    web: FakeWeb,
    host: FakeHost,
}

fn caps() -> emblem_engine::Capabilities {
    emblem_engine::Capabilities {
        engine: emblem_engine::EngineKind::Fake,
        isolated_world: true,
        agent_snapshot: true,
        agent_frames: true,
        agent_js_input: true,
        agent_trusted_input: true,
        ..Default::default()
    }
}

impl World {
    /// The real profile with Agent access on (`test_world` false), or a test world.
    fn new(test_world: bool) -> Res<World> {
        let state = BrowserState {
            world_is_test: test_world,
            kill_for_test: test_world,
            ..BrowserState::default()
        };
        // 2026-12-22T10:00:00Z.
        let clock = Arc::new(FakeClock::new(1_797_933_600_000));
        let mut w = World {
            engine: Engine::new(Registry::build(cmds::all())?, state, clock),
            web: FakeWeb::with_caps(caps()),
            host: FakeHost::new(),
        };
        if !test_world {
            w.exec(
                "settings.set",
                json!({ "key": "agent_access", "value": true }),
                Call::ui(),
            )?;
        }
        Ok(w)
    }

    fn run(&mut self, id: &str, params: Value, call: Call) -> Result<Outcome<Value>, EngineError> {
        self.engine
            .execute(id, params, call, &mut self.web, &mut self.host)
    }

    fn exec(&mut self, id: &str, params: Value, call: Call) -> Result<Value, EngineError> {
        match self.run(id, params, call)? {
            Outcome::Ready(v) => Ok(v),
            Outcome::Pending(r) => Err(EngineError::new(
                ErrorCode::Internal,
                format!("unexpected Pending({})", r.0),
            )),
        }
    }

    fn pending(&mut self, id: &str, params: Value, call: Call) -> Res<ReplyId> {
        match self.run(id, params, call)? {
            Outcome::Pending(r) => Ok(r),
            Outcome::Ready(v) => Err(format!("expected Pending, got {v}").into()),
        }
    }

    fn event(&mut self, e: WebEvent) -> Res<()> {
        self.engine.on_web_event(e, &mut self.web, &mut self.host)?;
        Ok(())
    }

    fn open(&mut self, params: Value) -> Res<TabId> {
        let out = self.exec("tab.new", params, Call::ui())?;
        Ok(serde_json::from_value(out["id"].clone())?)
    }

    /// The records handed over since the last take.
    fn take(&mut self) -> Vec<ActivityRecord> {
        std::mem::take(&mut self.host.activity)
    }

    /// Every record handed over so far as the log's lines.
    fn lines(&self) -> String {
        self.host
            .activity
            .iter()
            .map(ActivityRecord::to_line)
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn answer(&self, reply: ReplyId) -> Option<Result<Value, EngineError>> {
        self.host
            .replies
            .iter()
            .find(|(r, _)| *r == reply)
            .map(|(_, v)| v.clone())
    }

    /// The person approves a session of `mode` through the sheet, with Personal in its scope.
    fn approve(&mut self, mode: AgentMode) -> Res<u64> {
        let test_world = self.engine.snapshot().world_is_test;
        let reply = self.pending(
            "agent.requestSession",
            json!({
                "client": "claude-code",
                "version": "2.1",
                "mode": mode,
                "approval": test_world,
                "peer": { "pid": 42, "path": "/Users/jane/bin/agent", "signing": "signed com.example.agent team ABCDE12345" },
            }),
            Call::script(),
        )?;
        self.event(WebEvent::AgentSessionDecided {
            reply,
            approved: Some(mode),
            once: false,
            full: false,
            spaces: vec![SpaceId::FIRST],
        })?;
        let answer = self.answer(reply).ok_or("no answer")??;
        Ok(answer["session"].as_u64().ok_or("no session")?)
    }

    /// The person answers an origin ask of `call` on `tab`.
    fn grant(&mut self, tab: TabId, call: Call, allowed: bool) -> Res<()> {
        let reply = self.pending(
            "agent.requestOrigin",
            json!({ "id": tab.0, "level": "act" }),
            call,
        )?;
        self.event(WebEvent::AgentOriginDecided { reply, allowed })
    }

    fn last_facts(&self) -> Option<ReplyId> {
        self.web.applied.iter().rev().find_map(|e| match e {
            Effect::AgentElementFacts { reply, .. } => Some(*reply),
            _ => None,
        })
    }

    fn last_ask(&self) -> Option<ReplyId> {
        self.web.applied.iter().rev().find_map(|e| match e {
            Effect::AskAgentConfirm { reply, .. } => Some(*reply),
            _ => None,
        })
    }

    fn last_proof(&self) -> Option<ReplyId> {
        self.web.applied.iter().rev().find_map(|e| match e {
            Effect::ProveAgentConfirm { reply, .. } => Some(*reply),
            _ => None,
        })
    }

    fn last_act(&self) -> Option<ReplyId> {
        self.web.applied.iter().rev().find_map(|e| match e {
            Effect::AgentAct { reply, .. } | Effect::AgentFillForm { reply, .. } => Some(*reply),
            _ => None,
        })
    }

    fn facts(&mut self, facts: Value) -> Res<()> {
        let reply = self.last_facts().ok_or("no facts asked")?;
        self.event(WebEvent::EvalResult {
            reply,
            value: Ok(json!({ "facts": [facts] }).to_string()),
        })
    }
}

fn act(s: u64) -> Call {
    Call::script_for_agent(AgentGrant::approved(s, AgentMode::Act))
}

fn observe(s: u64) -> Call {
    Call::script_for_agent(AgentGrant::approved(s, AgentMode::Observe))
}

fn place_order() -> Value {
    json!({
        "ref": "e1", "tag": "button", "type": "", "autocomplete": "",
        "form": "https://shop.example/buy", "name": "Place order", "href": null, "download": false,
    })
}

fn act_payload() -> String {
    json!({
        "act": { "summary": "clicked button [ref=e1]", "is_trusted": true, "navigated": false },
        "snapshot": {
            "snapshot_id": "s9", "url": "https://shop.example/checkout", "title": "Shop",
            "mode": "interactive", "tree": "- button [ref=e1]", "ref_count": 1, "truncated": false
        }
    })
    .to_string()
}

fn click(w: &mut World, tab: TabId, call: Call) -> Res<ReplyId> {
    w.pending(
        "agent.act",
        json!({ "id": tab.0, "ref_id": "e1", "action": "click" }),
        call,
    )
}

/// What a test compares of a record: the kind, the tool, the decision, the outcome, the error.
fn gist(
    r: &ActivityRecord,
) -> (
    ActivityKind,
    Option<&str>,
    Option<Decision>,
    Option<&str>,
    Option<&str>,
) {
    (
        r.event,
        r.tool.as_deref(),
        r.decision,
        r.outcome.as_deref(),
        r.error_code.as_deref(),
    )
}

/// Stop while a call the person allowed is still working in the page: the page is told, the caller
/// hears why, and the log says "stopped".
#[test]
fn a_call_stopped_at_its_work_is_recorded_as_stopped() -> Res<()> {
    let mut w = World::new(false)?;
    let shop = w.open(json!({ "url": "https://shop.example/checkout" }))?;
    let s = w.approve(AgentMode::Act)?;
    w.grant(shop, act(s), true)?;
    let outer = click(&mut w, shop, act(s))?;
    w.facts(place_order())?;
    let bar = w.last_ask().ok_or("no ask")?;
    w.event(WebEvent::AgentConfirmDecided {
        reply: bar,
        allowed: true,
    })?;
    w.facts(place_order())?;
    let sent = w.last_act().ok_or("no act")?;
    w.take();
    w.engine
        .end_agent_session(s, SessionEnd::Stop, &mut w.web, &mut w.host);
    assert!(w.web.applied.contains(&Effect::AgentCancel {
        tab: shop,
        reply: sent
    }));
    let said = w.answer(outer).ok_or("no answer")?;
    assert_eq!(
        said.err().ok_or("not stopped")?.message,
        cmds::AGENT_STOPPED
    );
    let got: Vec<_> = w.take().iter().map(|r| (r.event, r.decision)).collect();
    assert_eq!(
        got,
        [
            (ActivityKind::Call, Some(Decision::Stopped)),
            (ActivityKind::Ended, None),
        ]
    );
    Ok(())
}

/// The heart of 3f, on the real profile and on a test world's approved session: the session's
/// start, its origin answers, its calls (auto, refused, held then approved, declined), and its end
/// each hand one record over, with the session, client and mode; the time is the engine's clock.
#[test]
fn an_approved_sessions_calls_and_events_are_recorded() -> Res<()> {
    for test_world in [false, true] {
        let mut w = World::new(test_world)?;
        let shop = w.open(json!({ "url": "https://shop.example/checkout" }))?;
        let other = w.open(json!({ "url": "https://other.example/" }))?;
        assert!(
            w.take().is_empty(),
            "the window's own calls are not recorded"
        );
        let s = w.approve(AgentMode::Act)?;
        let began = w.take();
        assert_eq!(began.len(), 1, "{began:?}");
        let b = &began[0];
        assert_eq!(
            (b.event, b.session, b.client.as_str(), b.mode.as_str()),
            (ActivityKind::Began, s, "claude-code", "act")
        );
        assert_eq!(b.ts, "2026-12-22T10:00:00.000Z");
        assert_eq!(
            serde_json::to_value(&b.args)?,
            json!({ "version": "2.1", "once": false, "scope": ["Personal", "Agent"], "peer": "signed com.example.agent team ABCDE12345" })
        );
        assert!(
            !b.to_line().contains("/Users/jane"),
            "never the peer's path"
        );

        // Origins: granted, then denied.
        w.grant(shop, act(s), true)?;
        w.grant(other, act(s), false)?;
        let got = w.take();
        let origins: Vec<_> = got
            .iter()
            .filter(|r| r.event == ActivityKind::Origin)
            .map(|r| (r.origin.clone().unwrap_or_default(), r.decision))
            .collect();
        assert_eq!(
            origins,
            [
                ("https://shop.example".to_owned(), Some(Decision::Approved)),
                ("https://other.example".to_owned(), Some(Decision::Denied)),
            ]
        );
        // The asks are calls too, answered later.
        assert_eq!(
            got.iter()
                .filter(|r| r.event == ActivityKind::Call)
                .map(|r| (r.tool.as_deref(), r.decision, r.error_code.as_deref()))
                .collect::<Vec<_>>(),
            [
                (Some("agent.requestOrigin"), Some(Decision::Auto), None),
                (
                    Some("agent.requestOrigin"),
                    Some(Decision::Auto),
                    Some("unavailable")
                ),
            ]
        );

        // An auto call answered at once: the tab, its origin, the size of the answer.
        let probe = w.exec("window.probe", json!({}), act(s))?;
        let got = w.take();
        assert_eq!(got.len(), 1);
        assert_eq!(
            gist(&got[0]),
            (
                ActivityKind::Call,
                Some("window.probe"),
                Some(Decision::Auto),
                None,
                None
            )
        );
        assert_eq!(
            got[0].bytes,
            Some(u64::try_from(serde_json::to_vec(&probe)?.len())?)
        );

        // A refused call: no grant on the other origin.
        let refused = click(&mut w, other, act(s)).expect_err("refused");
        assert!(refused.to_string().contains("unavailable") || !refused.to_string().is_empty());
        let got = w.take();
        assert_eq!(
            got.iter().map(gist).collect::<Vec<_>>(),
            [(
                ActivityKind::Call,
                Some("agent.act"),
                Some(Decision::Refused),
                None,
                Some("unavailable")
            )]
        );
        assert_eq!(
            (got[0].tab, got[0].origin.as_deref()),
            (Some(other.0), Some("https://other.example"))
        );
        // The mode refuses too: an observe session's act.
        w.exec(
            "agent.act",
            json!({ "id": shop.0, "ref_id": "e1", "action": "click" }),
            observe(s),
        )
        .expect_err("observe");
        assert_eq!(w.take()[0].decision, Some(Decision::Refused));

        // A held call, allowed: the confirm record, then the call, approved, once the page answers.
        let outer = click(&mut w, shop, act(s))?;
        w.facts(place_order())?;
        assert!(w.take().is_empty(), "nothing until it is decided");
        let bar = w.last_ask().ok_or("no ask")?;
        w.event(WebEvent::AgentConfirmDecided {
            reply: bar,
            allowed: true,
        })?;
        w.facts(place_order())?;
        let sent = w.last_act().ok_or("no act")?;
        w.event(WebEvent::EvalResult {
            reply: sent,
            value: Ok(act_payload()),
        })?;
        assert!(w.answer(outer).ok_or("no answer")?.is_ok());
        let got = w.take();
        assert_eq!(
            got.iter().map(gist).collect::<Vec<_>>(),
            [
                (
                    ActivityKind::Confirm,
                    Some("agent.act"),
                    Some(Decision::Approved),
                    Some("allowed"),
                    None
                ),
                (
                    ActivityKind::Call,
                    Some("agent.act"),
                    Some(Decision::Approved),
                    None,
                    None
                ),
            ]
        );
        assert_eq!(
            serde_json::to_value(&got[0].args)?,
            json!({ "action": "submit" })
        );
        assert_eq!(got[0].origin.as_deref(), Some("https://shop.example"));
        assert_eq!(
            serde_json::to_value(&got[1].args)?,
            json!({ "action": "click", "ref_id": "e1" })
        );
        assert!(got[1].bytes.is_some_and(|b| b > 0));

        // Declined.
        let outer = click(&mut w, shop, act(s))?;
        w.facts(place_order())?;
        let bar = w.last_ask().ok_or("no ask")?;
        w.event(WebEvent::AgentConfirmDecided {
            reply: bar,
            allowed: false,
        })?;
        assert!(w.answer(outer).ok_or("no answer")?.is_err());
        assert_eq!(
            w.take().iter().map(gist).collect::<Vec<_>>(),
            [
                (
                    ActivityKind::Confirm,
                    Some("agent.act"),
                    Some(Decision::Declined),
                    Some("declined"),
                    None
                ),
                (
                    ActivityKind::Call,
                    Some("agent.act"),
                    Some(Decision::Declined),
                    None,
                    Some("unavailable")
                ),
            ]
        );

        // No answer in time.
        click(&mut w, shop, act(s))?;
        w.facts(place_order())?;
        let bar = w.last_ask().ok_or("no ask")?;
        w.event(WebEvent::TimerFired { reply: bar })?;
        assert_eq!(
            w.take()
                .iter()
                .map(|r| (r.event, r.decision, r.outcome.clone()))
                .collect::<Vec<_>>(),
            [
                (
                    ActivityKind::Confirm,
                    Some(Decision::Declined),
                    Some("timed-out".to_owned())
                ),
                (ActivityKind::Call, Some(Decision::Declined), None),
            ]
        );

        // The session ends while a call is held: the call is stopped, then the session's end.
        click(&mut w, shop, act(s))?;
        w.facts(place_order())?;
        w.engine
            .end_agent_session(s, SessionEnd::Stop, &mut w.web, &mut w.host);
        let got = w.take();
        assert_eq!(
            got.iter().map(gist).collect::<Vec<_>>(),
            [
                (
                    ActivityKind::Call,
                    Some("agent.act"),
                    Some(Decision::Stopped),
                    None,
                    Some("unavailable")
                ),
                (ActivityKind::Ended, None, None, Some("stop"), None),
            ]
        );
        // Ended once: another end of it, and a later call of it, write nothing.
        w.engine
            .end_agent_session(s, SessionEnd::Closed, &mut w.web, &mut w.host);
        let _ = w.run("window.probe", json!({}), act(s));
        assert!(w.take().is_empty());
        // Every record carries the session, the client and the mode.
        assert!(
            w.host.activity.is_empty()
                && got
                    .iter()
                    .all(|r| r.session == s && r.client == "claude-code" && r.mode == "act")
        );
    }
    Ok(())
}

/// Plain script calls, and a test world's session that needed no person, record nothing; nor does a
/// session ask the person denied. A default install (Agent access off, no test world) never hands
/// a record over, so the file is never made (R6).
#[test]
fn plain_calls_and_unapproved_sessions_record_nothing() -> Res<()> {
    // A test world's plain calls and its session without approval.
    let mut w = World::new(true)?;
    let tab = w.open(json!({ "url": "https://a.example/" }))?;
    w.exec("window.probe", json!({}), Call::script())?;
    let answer = w.exec(
        "agent.requestSession",
        json!({ "client": "c", "mode": "act" }),
        Call::script(),
    )?;
    assert_eq!(answer["session"], 0);
    w.pending("agent.snapshot", json!({ "id": tab.0 }), Call::script())?;
    // A session the person denied.
    let reply = w.pending(
        "agent.requestSession",
        json!({ "client": "c", "mode": "act", "approval": true }),
        Call::script(),
    )?;
    w.event(WebEvent::AgentSessionDecided {
        reply,
        approved: None,
        once: false,
        full: false,
        spaces: vec![],
    })?;
    assert!(w.host.activity.is_empty(), "{:?}", w.host.activity);
    // A default install: the person's script calls with Agent access off.
    let mut w = World::new(true)?;
    w.engine = {
        let state = BrowserState::default();
        Engine::new(
            Registry::build(cmds::all())?,
            state,
            Arc::new(FakeClock::new(0)),
        )
    };
    w.open(json!({ "url": "https://a.example/" }))?;
    let _ = w.run("window.probe", json!({}), Call::script());
    let _ = w.run(
        "agent.requestSession",
        json!({ "client": "c", "mode": "act" }),
        Call::script(),
    );
    // Even a forged grant (no approval behind it) writes nothing.
    let _ = w.run("window.probe", json!({}), act(7));
    assert!(w.host.activity.is_empty(), "{:?}", w.host.activity);
    Ok(())
}

/// Agent access turned off ends every session in the log (`agent-access-off`), and nothing is
/// written after it, though a connection still sends calls with its old grant.
#[test]
fn agent_access_off_ends_the_log_of_every_session() -> Res<()> {
    let mut w = World::new(false)?;
    let s = w.approve(AgentMode::Act)?;
    w.take();
    w.exec(
        "settings.set",
        json!({ "key": "agent_access", "value": false }),
        Call::ui(),
    )?;
    assert_eq!(
        w.take().iter().map(gist).collect::<Vec<_>>(),
        [(
            ActivityKind::Ended,
            None,
            None,
            Some("agent-access-off"),
            None
        )]
    );
    let refused = w.run("window.probe", json!({}), act(s));
    assert!(refused.is_err());
    assert!(w.take().is_empty());
    Ok(())
}

/// A high-risk site: the bar's Allow, then Touch ID's answer, each a record; Touch ID declined and
/// a Mac that can't ask decline the call.
#[test]
fn the_touch_id_step_is_recorded() -> Res<()> {
    for (proof, outcome) in [
        (Proof::Denied, "touch-id-declined"),
        (Proof::NotPossible, "cant-ask"),
    ] {
        let mut w = World::new(false)?;
        w.exec(
            "settings.set",
            json!({ "key": "agent_confirm_hosts", "value": ["shop.example"] }),
            Call::ui(),
        )?;
        let shop = w.open(json!({ "url": "https://shop.example/checkout" }))?;
        let s = w.approve(AgentMode::Act)?;
        w.grant(shop, act(s), true)?;
        w.take();
        click(&mut w, shop, act(s))?;
        w.facts(place_order())?;
        let bar = w.last_ask().ok_or("no ask")?;
        w.event(WebEvent::AgentConfirmDecided {
            reply: bar,
            allowed: true,
        })?;
        let reply = w.last_proof().ok_or("no proof asked")?;
        w.event(WebEvent::AgentConfirmProved { reply, proof })?;
        let got = w.take();
        assert_eq!(
            got.iter()
                .map(|r| (r.event, r.decision, r.outcome.clone()))
                .collect::<Vec<_>>(),
            [
                (
                    ActivityKind::Confirm,
                    Some(Decision::Approved),
                    Some("allowed".to_owned())
                ),
                (
                    ActivityKind::Confirm,
                    Some(Decision::Declined),
                    Some(outcome.to_owned())
                ),
                (ActivityKind::Call, Some(Decision::Declined), None),
            ]
        );
        assert_eq!(
            serde_json::to_value(&got[0].args)?,
            json!({ "action": "submit", "touch_id": "listed" })
        );
    }
    Ok(())
}

/// The page changed after **Allow**: a record says so, and the call is approved but did not run.
#[test]
fn the_page_changed_after_allow_is_recorded() -> Res<()> {
    let mut w = World::new(false)?;
    let shop = w.open(json!({ "url": "https://shop.example/checkout" }))?;
    let s = w.approve(AgentMode::Act)?;
    w.grant(shop, act(s), true)?;
    w.take();
    click(&mut w, shop, act(s))?;
    w.facts(place_order())?;
    let bar = w.last_ask().ok_or("no ask")?;
    w.event(WebEvent::AgentConfirmDecided {
        reply: bar,
        allowed: true,
    })?;
    let mut changed = place_order();
    changed["name"] = json!("Place order now");
    w.facts(changed)?;
    assert_eq!(
        w.take().iter().map(gist).collect::<Vec<_>>(),
        [
            (
                ActivityKind::Confirm,
                Some("agent.act"),
                Some(Decision::Approved),
                Some("allowed"),
                None
            ),
            (
                ActivityKind::Confirm,
                Some("agent.act"),
                None,
                Some("page-changed"),
                None
            ),
            (
                ActivityKind::Call,
                Some("agent.act"),
                Some(Decision::Approved),
                None,
                Some("unavailable")
            ),
        ]
    );
    Ok(())
}

/// OK to a page's question is recorded as asked and allowed, without the page's words (#176).
#[test]
fn ok_to_a_pages_question_is_recorded_without_its_words() -> Res<()> {
    let mut w = World::new(false)?;
    let shop = w.open(json!({ "url": "https://shop.example/checkout" }))?;
    let s = w.approve(AgentMode::Act)?;
    w.grant(shop, act(s), true)?;
    w.take();
    w.event(WebEvent::Dialog {
        tab: shop,
        id: DialogId(1),
        kind: DialogKind::Prompt {
            message: "Delete Somsri?".to_owned(),
            default: String::new(),
        },
        origin: SiteUrl::parse("https://shop.example/")?,
    })?;
    w.pending(
        "agent.handleDialog",
        json!({ "id": shop.0, "accept": true, "text": "s3cret" }),
        act(s),
    )?;
    let bar = w.last_ask().ok_or("no ask")?;
    w.event(WebEvent::AgentConfirmDecided {
        reply: bar,
        allowed: true,
    })?;
    let got = w.take();
    assert_eq!(
        got.iter()
            .map(|r| (r.event, r.decision))
            .collect::<Vec<_>>(),
        [
            (ActivityKind::Confirm, Some(Decision::Approved)),
            (ActivityKind::Call, Some(Decision::Approved)),
        ]
    );
    assert_eq!(
        serde_json::to_value(&got[0].args)?,
        json!({ "action": "answer-question" })
    );
    let kept = serde_json::to_string(&got)?;
    assert!(
        !kept.contains("Somsri") && !kept.contains("s3cret"),
        "{kept}"
    );
    let line = emblem_domain::agent_activity::describe(&got[0]);
    assert!(line.contains("answer OK to a page's question"), "{line}");
    Ok(())
}

/// Secrets fed everywhere an agent can put them (a password fill, a card number in a form, an
/// `Authorization` header in the params, a JWT in an address, a token in the query) never reach a
/// line; a private tab is never named, nor its site.
#[test]
fn no_secret_and_no_private_tab_reaches_the_log() -> Res<()> {
    let jwt = "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.dozjgNryP4J3jVmNHl0w5N_XgL0n3I9PlFUP0THsR8U";
    let secrets = [
        "hunter2-very-secret",
        "4111111111111111",
        "Bearer sk-live-abcdef0123456789",
        jwt,
        "private-bank.example",
    ];
    for test_world in [false, true] {
        let mut w = World::new(test_world)?;
        let shop = w.open(json!({ "url": "https://shop.example/login" }))?;
        let private = w.open(json!({ "url": "https://private-bank.example/", "private": true }))?;
        let s = w.approve(AgentMode::Act)?;
        w.grant(shop, act(s), true)?;
        // A password fill, held and allowed, then run: the value goes to the page only.
        let password = json!({
            "ref": "e2", "tag": "input", "type": "password", "autocomplete": "current-password",
            "form": "https://shop.example/login", "name": "Password", "href": null, "download": false,
        });
        w.pending(
            "agent.act",
            json!({ "id": shop.0, "ref_id": "e2", "action": "fill", "value": secrets[0] }),
            act(s),
        )?;
        w.facts(password)?;
        let bar = w.last_ask().ok_or("no ask")?;
        w.event(WebEvent::AgentConfirmDecided {
            reply: bar,
            allowed: true,
        })?;
        let mut password = json!({
            "ref": "e2", "tag": "input", "type": "password", "autocomplete": "current-password",
            "form": "https://shop.example/login", "name": "Password", "href": null, "download": false,
        });
        w.facts(password.take())?;
        // A card number in a form, declined.
        let card = json!({
            "ref": "e3", "tag": "input", "type": "text", "autocomplete": "cc-number",
            "form": "https://shop.example/pay", "name": "Card", "href": null, "download": false,
        });
        w.pending(
            "agent.fillForm",
            json!({ "id": shop.0, "fields": [{ "ref_id": "e3", "value": secrets[1] }] }),
            act(s),
        )?;
        w.facts(card)?;
        let bar = w.last_ask().ok_or("no ask")?;
        w.event(WebEvent::AgentConfirmDecided {
            reply: bar,
            allowed: false,
        })?;
        // Params the commands refuse (an `Authorization` header, a stray field): the call is
        // recorded, its params are not.
        let _ = w.run(
            "agent.act",
            json!({ "id": shop.0, "ref_id": "e2", "action": "fill", "value": secrets[0], "headers": { "Authorization": secrets[2] } }),
            act(s),
        );
        let _ = w.run(
            "agent.fillForm",
            json!({ "id": shop.0, "fields": [{ "ref_id": "e3", "value": secrets[1] }], "Authorization": secrets[2] }),
            act(s),
        );
        // Addresses with a JWT in the path, the query and the fragment, and a token over 256 bytes.
        let _ = w.run(
            "tab.navigate",
            json!({ "id": shop.0, "url": format!("https://shop.example/cb/{jwt}?access_token={jwt}#id_token={jwt}") }),
            act(s),
        );
        let _ = w.run(
            "tab.new",
            json!({ "url": format!("https://shop.example/?q={}&auth={}", "z".repeat(300), secrets[2].replace(' ', "%20")) }),
            act(s),
        );
        // The private tab, by id, through every kind of call.
        for (cmd, params) in [
            (
                "agent.act",
                json!({ "id": private.0, "ref_id": "e1", "action": "fill", "value": secrets[0] }),
            ),
            ("agent.snapshot", json!({ "id": private.0 })),
            ("page.text", json!({ "id": private.0 })),
            (
                "tab.navigate",
                json!({ "id": private.0, "url": "https://shop.example/" }),
            ),
            ("tab.close", json!({ "id": private.0 })),
        ] {
            let _ = w.run(cmd, params, act(s));
        }
        let lines = w.lines();
        assert!(w.host.activity.len() > 8, "{lines}");
        for secret in secrets {
            assert!(
                !lines.contains(secret),
                "{test_world}: {secret} in\n{lines}"
            );
        }
        assert!(!lines.contains("eyJ"), "{lines}");
        assert!(!lines.contains("sk-live"), "{lines}");
        assert!(
            w.host.activity.iter().all(|r| r.tab != Some(private.0)),
            "the private tab is never named"
        );
        // Each line is one record that reads back.
        for line in lines.lines() {
            assert!(ActivityRecord::from_line(line).is_some(), "{line}");
        }
    }
    Ok(())
}

/// Agent access going off ends each session in the log once (ADR-010 decision 3), whichever side
/// sees it first: on the real profile the engine writes the `ended` record when the setting goes
/// off, and the app's Stop path for the same session (the router's news, handed to
/// `end_agent_session`) writes nothing more. An approval the sheet still shows is answered
/// `AGENT_ACCESS_OFF`, as a denial: no session, no record.
#[test]
fn agent_access_off_ends_each_session_once_and_answers_the_sheets_ask() -> Res<()> {
    let mut w = World::new(false)?;
    let (a, b) = (w.approve(AgentMode::Act)?, w.approve(AgentMode::Observe)?);
    let waiting = w.pending(
        "agent.requestSession",
        json!({ "client": "late-agent", "version": "1", "mode": "act" }),
        Call::script(),
    )?;
    w.take();
    w.exec(
        "settings.set",
        json!({ "key": "agent_access", "value": false }),
        Call::ui(),
    )?;
    let denied = w.answer(waiting).ok_or("the ask was not answered")?;
    let err = denied.err().ok_or("the ask was approved")?;
    assert_eq!(err.code, ErrorCode::Unavailable);
    assert_eq!(err.message, cmds::AGENT_ACCESS_OFF);
    // The app's Stop path for both sessions, as `Browser::agent_news` hands it over.
    for s in [a, b] {
        w.engine
            .end_agent_session(s, SessionEnd::AccessOff, &mut w.web, &mut w.host);
    }
    let ended: Vec<(u64, Option<String>)> = w
        .take()
        .into_iter()
        .map(|r| {
            assert_eq!(r.event, ActivityKind::Ended);
            (r.session, r.outcome)
        })
        .collect();
    let off = Some("agent-access-off".to_owned());
    assert_eq!(ended, [(a, off.clone()), (b, off)]);
    // A person's Allow that comes too late finds nothing to approve.
    w.event(WebEvent::AgentSessionDecided {
        reply: waiting,
        approved: Some(AgentMode::Act),
        once: false,
        full: false,
        spaces: Vec::new(),
    })?;
    assert!(w.take().is_empty());
    Ok(())
}

/// In a test world the setting does not tie a session the person approved through the sheet, so
/// the engine ends nothing by itself; the app, seeing the setting go from on to off, ends each
/// session (`end_agent_session`, one `ended` record each) and denies the sheet's asks
/// (`deny_agent_session_asks`).
#[test]
fn in_a_test_world_the_apps_access_off_path_writes_the_one_ended_record() -> Res<()> {
    let mut w = World::new(true)?;
    let s = w.approve(AgentMode::Act)?;
    let waiting = w.pending(
        "agent.requestSession",
        json!({ "client": "late-agent", "version": "1", "mode": "act", "approval": true }),
        Call::script(),
    )?;
    w.take();
    for on in [true, false] {
        w.exec(
            "settings.setForTest",
            json!({ "key": "agent_access", "value": on }),
            Call::script(),
        )?;
    }
    assert!(
        w.take().is_empty(),
        "the engine ends nothing in a test world"
    );
    assert!(w.answer(waiting).is_none());
    w.engine.deny_agent_session_asks(&mut w.host);
    w.engine
        .end_agent_session(s, SessionEnd::AccessOff, &mut w.web, &mut w.host);
    let err = w
        .answer(waiting)
        .ok_or("not answered")?
        .err()
        .ok_or("approved")?;
    assert_eq!(err.message, cmds::AGENT_ACCESS_OFF);
    assert_eq!(
        w.take()
            .iter()
            .map(|r| (r.session, r.event, r.outcome.clone()))
            .collect::<Vec<_>>(),
        [(s, ActivityKind::Ended, Some("agent-access-off".to_owned()))]
    );
    Ok(())
}
