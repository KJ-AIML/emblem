//! What this engine says it can do on the real profile, joined to the engine's own gates
//! (ADR-010): `capabilities_for(&World::Real)` is what the shipped app gives `Engine::execute`, so
//! the two are tested together here and cannot drift apart. The engine's tests alone could not
//! see that every gate was open and the flags behind them were off.
//!
//! The web engine is `FakeWeb` with this crate's real flags: no window, no page, no profile.
//! `emblem-web-wk` includes this file too, so both systems pass the same tests with their own flags.

use std::error::Error;
use std::sync::Arc;

use emblem_domain::agent_activity::SessionEnd;
use emblem_domain::consequence::{ConfirmAsk, Consequence, Risk, SensitiveField};
use emblem_domain::{BrowserState, DialogKind};
use emblem_engine::agent_access::{AgentGrant, AgentMode};
use emblem_engine::{Call, Effect, Engine, EngineError, Outcome, Registry, WebEvent, cmds};
use emblem_primitives::{DialogId, ErrorCode, ReplyId, SiteUrl, SpaceId, TabId};
use emblem_testkit::{FakeClock, FakeHost, FakeWeb};
use serde_json::{Value, json};

use crate::{World, capabilities_for};

type Res<T> = Result<T, Box<dyn Error>>;

/// The commands that map a page and act in it, each with params for tab `t`.
fn commands(t: TabId) -> [(&'static str, Value); 6] {
    [
        ("agent.snapshot", json!({ "id": t.0 })),
        ("agent.findRefs", json!({ "id": t.0, "query": "Name" })),
        ("agent.waitFor", json!({ "id": t.0, "condition": "load" })),
        ("agent.act", act_on(t, "click")),
        (
            "agent.fillForm",
            json!({ "id": t.0, "fields": [{ "ref_id": "e1", "value": "Somsri" }] }),
        ),
        ("agent.handleDialog", json!({ "id": t.0, "accept": true })),
    ]
}

const CHANGE_A_PAGE: [&str; 3] = ["agent.act", "agent.fillForm", "agent.handleDialog"];

fn act_on(t: TabId, action: &str) -> Value {
    json!({ "id": t.0, "ref_id": "e1", "action": action })
}

/// Who calls: an approved session, or (`None`) a plain connection with none.
type Who = Option<AgentGrant>;

fn grant(session: u64, mode: AgentMode) -> Who {
    Some(AgentGrant::approved(session, mode))
}

fn call(who: Who) -> Call {
    who.map_or_else(Call::script, Call::script_for_agent)
}

/// The engine as the shipped app runs it on the real profile, and its fakes.
struct Real {
    engine: Engine,
    web: FakeWeb,
    host: FakeHost,
    clock: Arc<FakeClock>,
}

impl Real {
    fn new(agent_access: bool) -> Res<Real> {
        let clock = Arc::new(FakeClock::new(0));
        let mut real = Real {
            engine: Engine::new(
                Registry::build(cmds::all())?,
                BrowserState::default(),
                clock.clone(),
            ),
            web: FakeWeb::with_caps(capabilities_for(&World::Real)),
            host: FakeHost::new(),
            clock,
        };
        real.access(agent_access)?;
        Ok(real)
    }

    fn access(&mut self, on: bool) -> Res<()> {
        self.ui(
            "settings.set",
            json!({ "key": "agent_access", "value": on }),
        )?;
        Ok(())
    }

    fn exec(&mut self, id: &str, params: Value, call: Call) -> Result<Outcome<Value>, EngineError> {
        self.clock.advance(150); // under ADR-011's call rate
        self.engine
            .execute(id, params, call, &mut self.web, &mut self.host)
    }

    fn ui(&mut self, id: &str, params: Value) -> Res<Value> {
        match self.exec(id, params, Call::ui())? {
            Outcome::Ready(v) => Ok(v),
            Outcome::Pending(_) => Err(format!("{id} is pending").into()),
        }
    }

    fn event(&mut self, e: WebEvent) -> Res<()> {
        self.engine.on_web_event(e, &mut self.web, &mut self.host)?;
        Ok(())
    }

    /// A tab the person opened, its page loaded.
    fn open(&mut self, url: &str, private: bool) -> Res<TabId> {
        let out = self.ui("tab.new", json!({ "url": url, "private": private }))?;
        let tab = serde_json::from_value(out["id"].clone())?;
        self.event(WebEvent::LoadFinished { tab })?;
        Ok(tab)
    }

    /// A session the person approved in `mode`, with `spaces` turned on.
    fn approve(&mut self, mode: AgentMode, spaces: &[SpaceId]) -> Res<u64> {
        let ask = json!({ "client": "helper", "version": "1", "mode": mode });
        let Outcome::Pending(reply) = self.exec("agent.requestSession", ask, Call::script())?
        else {
            return Err("answered at once".into());
        };
        self.event(WebEvent::AgentSessionDecided {
            reply,
            approved: Some(mode),
            once: false,
            full: false,
            spaces: spaces.to_vec(),
        })?;
        let answer = self.answer(reply).ok_or("no answer")??;
        Ok(answer["session"].as_u64().ok_or("no session")?)
    }

    /// The person allows `s` to act on `tab`'s site.
    fn allow_site(&mut self, s: u64, tab: TabId) -> Res<()> {
        let ask = json!({ "id": tab.0, "level": "act" });
        if let Outcome::Pending(reply) =
            self.exec("agent.requestOrigin", ask, call(grant(s, AgentMode::Act)))?
        {
            self.event(WebEvent::AgentOriginDecided {
                reply,
                allowed: true,
            })?;
            self.answer(reply).ok_or("no answer")??;
        }
        Ok(())
    }

    fn dialog(&mut self, tab: TabId, id: u64) -> Res<()> {
        self.event(WebEvent::Dialog {
            tab,
            id: DialogId(id),
            kind: DialogKind::Confirm {
                message: "Keep going?".to_owned(),
            },
            origin: SiteUrl::parse("https://form.example/")?,
        })
    }

    fn answer(&self, reply: ReplyId) -> Option<Result<Value, EngineError>> {
        self.host
            .replies
            .iter()
            .find(|(r, _)| *r == reply)
            .map(|(_, v)| v.clone())
    }

    /// What reached the page to change it.
    fn changed(&self) -> usize {
        self.web
            .applied
            .iter()
            .filter(|e| {
                matches!(
                    e,
                    Effect::AgentAct { .. }
                        | Effect::AgentFillForm { .. }
                        | Effect::AnswerDialog { .. }
                )
            })
            .count()
    }

    /// Answers the element-facts read of the last call with `facts`.
    fn page_says(&mut self, facts: &Value) -> Res<()> {
        self.page_says_all(std::slice::from_ref(facts))
    }

    fn page_says_all(&mut self, facts: &[Value]) -> Res<()> {
        let reply = self
            .web
            .applied
            .iter()
            .rev()
            .find_map(|e| match e {
                Effect::AgentElementFacts { reply, .. } => Some(*reply),
                _ => None,
            })
            .ok_or("no facts asked")?;
        self.event(WebEvent::EvalResult {
            reply,
            value: Ok(json!({ "facts": facts }).to_string()),
        })
    }

    /// The bar shown to the person, if one is.
    fn bar(&self) -> Option<(ReplyId, ConfirmAsk)> {
        self.web.applied.iter().rev().find_map(|e| match e {
            Effect::AskAgentConfirm { reply, ask, .. } => Some((*reply, ask.clone())),
            _ => None,
        })
    }

    /// Every command is refused on `tab`, for `why`; nothing reaches the page.
    fn all_refused(&mut self, tab: TabId, who: Who, why: &str) -> Res<()> {
        for (id, params) in commands(tab) {
            let before = self.changed();
            match self.exec(id, params, call(who)) {
                Err(e) if e.message.contains(why) => {}
                other => return Err(format!("{id}: want {why:?}, got {other:?}").into()),
            }
            assert_eq!(self.changed(), before, "{id}");
        }
        Ok(())
    }
}

fn fact(tag: &str, kind: &str, form: bool, name: &str) -> Value {
    json!({
        "ref": "e1", "tag": tag, "type": kind, "autocomplete": "",
        "form": if form { json!("https://form.example/send") } else { Value::Null },
        "name": name, "href": null, "download": false, "editable": false,
    })
}

/// The bug this pins: an approved `act` session on the real profile with the site granted, and
/// every one of these commands answered "not supported by this engine".
#[test]
fn an_approved_session_can_fill_a_form_on_the_real_profile() -> Res<()> {
    let mut real = Real::new(true)?;
    let form = real.open("https://form.example/", false)?;
    let s = real.approve(AgentMode::Act, &[SpaceId::FIRST])?;
    real.allow_site(s, form)?;
    let act = grant(s, AgentMode::Act);
    for (id, params) in commands(form) {
        if id == "agent.handleDialog" {
            real.dialog(form, 1)?;
        }
        let before = real.changed();
        real.exec(id, params, call(act))
            .map_err(|e| format!("{id}: {}", e.message))?;
        if matches!(id, "agent.act" | "agent.fillForm") {
            // Emblem reads what the element is first; an ordinary one is not held.
            real.page_says(&fact("input", "text", true, "Name"))?;
        }
        if id == "agent.handleDialog" {
            // OK to the page's own question is the person's to allow (#176).
            assert_eq!(real.changed(), before, "{id} did not wait");
            let (reply, _) = real.bar().ok_or("not held")?;
            real.event(WebEvent::AgentConfirmDecided {
                reply,
                allowed: true,
            })?;
        } else {
            assert!(real.bar().is_none(), "{id} did not need the person");
        }
        if CHANGE_A_PAGE.contains(&id) {
            assert_eq!(real.changed(), before + 1, "{id} did not reach the page");
        }
    }
    Ok(())
}

/// A grant is for the site in the tab's address. A frame on that page works when it is of the
/// same site, and needs its own grant when it is another's, whatever the action.
#[test]
fn a_frame_of_another_site_needs_that_sites_grant() -> Res<()> {
    let mut real = Real::new(true)?;
    let form = real.open("https://form.example/", false)?;
    let pay = real.open("https://www.paypal.com/", false)?;
    let s = real.approve(AgentMode::Act, &[SpaceId::FIRST])?;
    let act = grant(s, AgentMode::Act);
    real.allow_site(s, form)?;
    let framed = |action: &str| json!({ "id": form.0, "ref_id": "f1:e1", "action": action, "value": "x", "keys": "Tab" });
    let fill = json!({ "id": form.0, "fields": [{ "ref_id": "f1:e1", "value": "x" }] });
    let from = |origin: Value| {
        let mut f = fact("input", "text", true, "Name");
        f["origin"] = origin;
        f
    };
    let calls: Vec<(&str, Value)> = ["click", "fill", "select", "hover", "focus", "press"]
        .into_iter()
        .map(|a| ("agent.act", framed(a)))
        .chain([("agent.fillForm", fill)])
        .collect();
    let stranger = json!("https://www.paypal.com");
    for (origin, why) in [
        (json!("https://form.example"), None),
        (stranger.clone(), Some("a page of https://www.paypal.com")),
        (json!("null"), Some(cmds::AGENT_FRAME_NO_ORIGIN)),
        (Value::Null, Some(cmds::AGENT_FRAME_NO_ORIGIN)),
    ] {
        for (cmd, params) in &calls {
            let before = real.changed();
            let Outcome::Pending(outer) = real.exec(cmd, params.clone(), call(act))? else {
                return Err("ran at once".into());
            };
            real.page_says(&from(origin.clone()))?;
            match why {
                None => assert_eq!(real.changed(), before + 1, "{params}"),
                Some(why) => {
                    assert_eq!(real.changed(), before, "{origin} {params}");
                    let said = real.answer(outer).ok_or("no answer")?;
                    let said = said.expect_err("refused").message;
                    assert!(said.contains(why), "{origin} {params}: {said}");
                }
            }
        }
    }
    // Granted, the frame works, and what is held there is named and judged as that site's.
    real.allow_site(s, pay)?;
    real.exec("agent.act", framed("click"), call(act))?;
    let mut send = fact("button", "submit", true, "Next");
    send["origin"] = stranger;
    real.page_says(&send)?;
    let (_, ask) = real.bar().ok_or("not held")?;
    assert_eq!(ask.summary(), "submit a form on https://www.paypal.com");
    assert!(matches!(ask.risk, Risk::High(_)), "{ask:?}");
    Ok(())
}

/// Stop, while a fill is still working in the page: the page is told to do no more, and the agent
/// hears that the session ended. Another session's call is left alone.
#[test]
fn stop_ends_a_fill_that_is_still_working() -> Res<()> {
    let mut real = Real::new(true)?;
    let form = real.open("https://form.example/", false)?;
    let other = real.open("https://form.example/2", false)?;
    let mut waiting = Vec::new();
    for tab in [form, other] {
        let s = real.approve(AgentMode::Act, &[SpaceId::FIRST])?;
        real.allow_site(s, tab)?;
        let fill = json!({ "id": tab.0, "fields": [{ "ref_id": "e1", "value": "x" }] });
        let Outcome::Pending(outer) =
            real.exec("agent.fillForm", fill, call(grant(s, AgentMode::Act)))?
        else {
            return Err("ran at once".into());
        };
        real.page_says(&fact("input", "text", true, "Name"))?;
        waiting.push((s, outer));
    }
    let [(first, outer), (_, left)] = waiting[..] else {
        return Err("two calls".into());
    };
    let why = emblem_domain::agent_activity::SessionEnd::Stop;
    real.engine
        .end_agent_session(first, why, &mut real.web, &mut real.host);
    let stopped: Vec<_> = real
        .web
        .applied
        .iter()
        .filter_map(|e| match e {
            Effect::AgentCancel { tab, .. } => Some(*tab),
            _ => None,
        })
        .collect();
    assert_eq!(stopped, [form]);
    let said = real.answer(outer).ok_or("no answer")?;
    assert_eq!(said.expect_err("stopped").message, cmds::AGENT_STOPPED);
    assert!(real.answer(left).is_none());
    Ok(())
}

/// The bar names one thing, and **Allow once** is for that: a call that would also do another is
/// refused, and one that does the same to several fields says how many.
#[test]
fn one_yes_covers_one_kind_of_thing() -> Res<()> {
    let mut real = Real::new(true)?;
    let form = real.open("https://form.example/", false)?;
    let s = real.approve(AgentMode::Act, &[SpaceId::FIRST])?;
    real.allow_site(s, form)?;
    let fill = json!({ "id": form.0, "fields": [
        { "ref_id": "e1", "value": "x" }, { "ref_id": "e2", "value": "true" },
    ] });
    let secret = fact("input", "password", true, "Password");
    let mut again = secret.clone();
    again["name"] = json!("Again");
    let send = fact("button", "submit", true, "I agree");
    let act = grant(s, AgentMode::Act);
    let Outcome::Pending(outer) = real.exec("agent.fillForm", fill.clone(), call(act))? else {
        return Err("ran at once".into());
    };
    real.page_says_all(&[secret.clone(), send])?;
    assert!(real.bar().is_none(), "not asked as the first of the two");
    let said = real.answer(outer).ok_or("no answer")?;
    assert_eq!(
        said.expect_err("refused").message,
        cmds::AGENT_ONE_ASK_PER_CALL
    );
    assert_eq!(real.changed(), 0);
    real.exec("agent.fillForm", fill, call(act))?;
    real.page_says_all(&[secret, again])?;
    let (_, ask) = real.bar().ok_or("not held")?;
    assert!(ask.element.ends_with(" and 1 more"), "{}", ask.element);
    Ok(())
}

#[test]
fn nothing_acts_without_access_a_session_its_mode_and_the_site() -> Res<()> {
    // Agent access off: with a grant the app may still hold, and without one.
    let mut off = Real::new(false)?;
    let tab = off.open("https://form.example/", false)?;
    off.all_refused(tab, None, cmds::AGENT_TEST_WORLD_ONLY)?;
    off.all_refused(tab, grant(1, AgentMode::Dev), cmds::AGENT_TEST_WORLD_ONLY)?;

    let mut real = Real::new(true)?;
    let form = real.open("https://form.example/", false)?;
    real.dialog(form, 1)?;
    // No approved session: none at all, and a session id nobody approved.
    real.all_refused(form, None, cmds::AGENT_NEEDS_SESSION)?;
    real.all_refused(form, grant(77, AgentMode::Act), "no tab")?;
    // Observe mode reads and never changes a page.
    let watcher = real.approve(AgentMode::Observe, &[SpaceId::FIRST])?;
    // It can read once the page's question is out of the way: a page stands still while it asks.
    real.ui("dialog.answer", json!({ "id": 1, "answer": "cancel" }))?;
    let persons = real.changed();
    for (id, params) in commands(form) {
        if id == "agent.handleDialog" {
            real.dialog(form, 2)?;
        }
        let got = real.exec(id, params, call(grant(watcher, AgentMode::Observe)));
        if CHANGE_A_PAGE.contains(&id) {
            let e = got.expect_err(id);
            assert!(
                e.message.contains("needs an agent session in act mode"),
                "{id}: {}",
                e.message
            );
        } else {
            assert!(matches!(got, Ok(Outcome::Pending(_))), "{id}: {got:?}");
        }
    }
    // Act mode without the person's yes for this site.
    let s = real.approve(AgentMode::Act, &[SpaceId::FIRST])?;
    let act = grant(s, AgentMode::Act);
    for (id, params) in commands(form) {
        if CHANGE_A_PAGE.contains(&id) {
            let e = real.exec(id, params, call(act)).expect_err(id);
            assert_eq!(e.code, ErrorCode::Unavailable, "{id}");
            assert!(e.message.contains("https://form.example"), "{}", e.message);
        }
    }
    assert_eq!(real.changed(), persons, "only the person's own Cancel");
    // After Stop, and after Agent access goes off.
    real.allow_site(s, form)?;
    real.engine
        .end_agent_session(s, SessionEnd::Stop, &mut real.web, &mut real.host);
    real.all_refused(form, act, "no tab")?;
    let s = real.approve(AgentMode::Act, &[SpaceId::FIRST])?;
    real.allow_site(s, form)?;
    real.access(false)?;
    real.all_refused(form, grant(s, AgentMode::Act), cmds::AGENT_TEST_WORLD_ONLY)
}

#[test]
fn private_internal_and_unshared_tabs_stay_out_of_reach() -> Res<()> {
    let mut real = Real::new(true)?;
    let form = real.open("https://form.example/", false)?;
    let private = real.open("https://form.example/", true)?;
    let settings: TabId =
        serde_json::from_value(real.ui("page.open", json!({ "page": "settings" }))?["id"].clone())?;
    let s = real.approve(AgentMode::Act, &[SpaceId::FIRST])?;
    let act = grant(s, AgentMode::Act);
    // The site is granted, so only the tab's own privacy stands in the way.
    real.allow_site(s, form)?;
    real.all_refused(private, act, "no tab")?;
    real.all_refused(settings, act, "internal page")?;
    // A session the person shared no space with sees none of their tabs.
    let alone = real.approve(AgentMode::Act, &[])?;
    real.all_refused(form, grant(alone, AgentMode::Act), "no tab")
}

#[test]
fn the_person_still_decides_submits_passwords_and_banks() -> Res<()> {
    let mut real = Real::new(true)?;
    let form = real.open("https://form.example/", false)?;
    let bank = real.open("https://www.paypal.com/signin", false)?;
    let s = real.approve(AgentMode::Act, &[SpaceId::FIRST])?;
    real.allow_site(s, form)?;
    real.allow_site(s, bank)?;
    let button = fact("button", "submit", true, "Next");
    let press =
        |keys: &str| json!({ "id": form.0, "ref_id": "e1", "action": "press", "keys": keys });
    let high = |r: Risk| matches!(r, Risk::High(_));
    for (tab, cmd, params, facts, want) in [
        (
            form,
            "agent.act",
            act_on(form, "click"),
            &button,
            Consequence::Submit,
        ),
        (
            form,
            "agent.act",
            act_on(form, "check"),
            &button,
            Consequence::Submit,
        ),
        (
            form,
            "agent.act",
            press("Space"),
            &button,
            Consequence::Submit,
        ),
        (
            form,
            "agent.act",
            press("Enter"),
            &fact("input", "text", true, "Name"),
            Consequence::Submit,
        ),
        (
            form,
            "agent.act",
            press("Enter"),
            &fact("textarea", "", false, "Message"),
            Consequence::EnterText,
        ),
        (
            form,
            "agent.fillForm",
            json!({ "id": form.0, "fields": [{ "ref_id": "e1", "value": "true" }] }),
            &button,
            Consequence::Submit,
        ),
        (
            form,
            "agent.fillForm",
            json!({ "id": form.0, "fields": [{ "ref_id": "e1", "value": "x" }] }),
            &fact("input", "password", true, "Password"),
            Consequence::Sensitive(SensitiveField::Password),
        ),
        (
            form,
            "agent.act",
            json!({ "id": form.0, "ref_id": "e1", "action": "select", "value": "Delete all" }),
            &fact("div", "", true, "Actions"),
            Consequence::Click {
                name: "delete".to_owned(),
            },
        ),
        (
            bank,
            "agent.act",
            act_on(bank, "click"),
            &button,
            Consequence::Submit,
        ),
    ] {
        let before = real.changed();
        let Outcome::Pending(outer) =
            real.exec(cmd, params.clone(), call(grant(s, AgentMode::Act)))?
        else {
            return Err(format!("{cmd} {params}: ran at once").into());
        };
        real.page_says(facts)?;
        let (bar, ask) = real.bar().ok_or("not held")?;
        assert_eq!(ask.consequence, want, "{cmd} {params}");
        assert_eq!(high(ask.risk), tab == bank, "{cmd} {params}");
        assert_eq!(real.changed(), before, "{cmd} {params}: held");
        real.event(WebEvent::AgentConfirmDecided {
            reply: bar,
            allowed: false,
        })?;
        let said = real.answer(outer).ok_or("no answer")?;
        assert!(
            said.is_err_and(|e| e.message.starts_with(cmds::AGENT_CONFIRM_DECLINED)),
            "{cmd} {params}"
        );
        assert_eq!(real.changed(), before, "{cmd} {params}: declined");
    }
    Ok(())
}

/// Not opened with the others: bodies and the console can hold more than a person sees, and
/// marks and storage wait for their own decision.
#[test]
fn the_developer_flags_stay_off_on_the_real_profile() {
    let real = capabilities_for(&World::Real);
    assert!(!real.agent_network_bodies);
    assert!(!real.agent_console_native);
    assert!(!real.agent_screenshot_marks);
}
