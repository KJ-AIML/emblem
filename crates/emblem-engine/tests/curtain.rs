//! Hide anything (the Curtain, F7) through `Engine::execute` and `Engine::on_web_event`, with the
//! real registry and the fakes of `emblem-testkit`: `curtain.pick` (⇧⌘H) starts an element picker
//! in the page and waits (`Pending`, a 60 s timer on the same reply) for what the person chose;
//! the answer becomes a rule for the page's host, written for a normal tab and kept in memory for
//! a private or bench tab (R4); `curtain.list` (⇧⌘U) opens `emblem://hidden`; `curtain.remove`
//! takes a rule off. The web engine is told what to hide by `Effect::SetHidden`, one host at a
//! time, and by `Effect::StartPick` and `Effect::EndPick`.
//!
//! Every step checks that the state tells the truth about the web views (R1) and that the engine
//! refused no effect for an internal page.

use std::error::Error;
use std::sync::Arc;

use emblem_domain::curtain::{self, HiddenRule, MAX_HOSTS, MAX_RULES_PER_HOST};
use emblem_domain::{BrowserState, Life, Tab};
use emblem_engine::{
    Call, Effect, Engine, EngineError, INTERNAL_PAGE_REFUSED, Outcome, PickEnd, Registry, WebEvent,
    cmds,
};
use emblem_primitives::{ErrorCode, Millis, ReplyId, SiteUrl, TabId};
use emblem_store::Record;
use emblem_testkit::{FakeClock, FakeHost, FakeWeb};
use serde_json::{Value, json};

type Res<T> = Result<T, Box<dyn Error>>;

const SITE: &str = "https://news.example/front";
const SITE_HOST: &str = "news.example";

struct W {
    engine: Engine,
    web: FakeWeb,
    host: FakeHost,
    clock: Arc<FakeClock>,
}

impl W {
    fn new() -> Res<W> {
        W::with_state(BrowserState::default())
    }

    fn test_world() -> Res<W> {
        W::with_state(BrowserState {
            world_is_test: true,
            ..BrowserState::default()
        })
    }

    fn with_state(state: BrowserState) -> Res<W> {
        let clock = Arc::new(FakeClock::new(1_000));
        Ok(W {
            engine: Engine::new(Registry::build(cmds::all())?, state, clock.clone()),
            web: FakeWeb::new(),
            host: FakeHost::new(),
            clock,
        })
    }

    fn state(&self) -> &BrowserState {
        self.engine.snapshot()
    }

    fn tab(&self, id: TabId) -> Res<&Tab> {
        Ok(self
            .state()
            .strip
            .get(id)
            .ok_or_else(|| format!("no tab {}", id.0))?)
    }

    fn check(&self) -> Result<(), EngineError> {
        let mut in_state: Vec<TabId> = self
            .state()
            .strip
            .tabs
            .iter()
            .filter(|t| t.life.has_view())
            .map(|t| t.id)
            .collect();
        in_state.sort();
        let internal_with_view = self
            .state()
            .strip
            .tabs
            .iter()
            .any(|t| t.life == Life::Internal && t.life.has_view());
        let refused = self
            .engine
            .last_effect_errors()
            .iter()
            .any(|e| e.message.starts_with(INTERNAL_PAGE_REFUSED));
        if in_state != self.web.live() || internal_with_view || refused {
            return Err(EngineError::new(
                ErrorCode::Internal,
                format!(
                    "state {in_state:?} vs web {:?}, internal with view {internal_with_view}, \
                     refused {refused}",
                    self.web.live()
                ),
            ));
        }
        Ok(())
    }

    fn exec(&mut self, id: &str, params: Value, call: Call) -> Result<Outcome<Value>, EngineError> {
        let out = self
            .engine
            .execute(id, params, call, &mut self.web, &mut self.host);
        self.check()?;
        out
    }

    fn ready(&mut self, id: &str, params: Value, call: Call) -> Result<Value, EngineError> {
        match self.exec(id, params, call)? {
            Outcome::Ready(v) => Ok(v),
            Outcome::Pending(r) => Err(EngineError::new(
                ErrorCode::Internal,
                format!("unexpected Pending({})", r.0),
            )),
        }
    }

    fn ui(&mut self, id: &str, params: Value) -> Result<Value, EngineError> {
        self.ready(id, params, Call::ui())
    }

    fn pending(&mut self, id: &str, params: Value) -> Result<ReplyId, EngineError> {
        match self.exec(id, params, Call::ui())? {
            Outcome::Pending(r) => Ok(r),
            Outcome::Ready(v) => Err(EngineError::new(
                ErrorCode::Internal,
                format!("expected Pending, got Ready({v})"),
            )),
        }
    }

    fn web_event(&mut self, e: WebEvent) -> Result<(), EngineError> {
        let out = self.engine.on_web_event(e, &mut self.web, &mut self.host);
        self.check()?;
        out
    }

    /// `tab.new` from the window, loaded and selected: the id.
    fn open(&mut self, url: &str) -> Res<TabId> {
        let out = self.ui("tab.new", json!({ "url": url }))?;
        Ok(serde_json::from_value(out["id"].clone())?)
    }

    fn open_private(&mut self, url: &str) -> Res<TabId> {
        let out = self.ui("tab.newPrivate", json!({}))?;
        let id: TabId = serde_json::from_value(out["id"].clone())?;
        self.ui("tab.navigate", json!({ "id": id.0, "url": url }))?;
        Ok(id)
    }

    /// A tab a script opens in a test world: a bench tab.
    fn open_bench(&mut self, url: &str) -> Res<TabId> {
        let out = self.ready("tab.new", json!({ "url": url }), Call::script())?;
        Ok(serde_json::from_value(out["id"].clone())?)
    }

    /// The reply every answer for `reply` carries, exactly one.
    fn answer(&self, reply: ReplyId) -> Res<Result<Value, EngineError>> {
        let all: Vec<_> = self
            .host
            .replies
            .iter()
            .filter(|(r, _)| *r == reply)
            .map(|(_, v)| v.clone())
            .collect();
        match all.as_slice() {
            [one] => Ok(one.clone()),
            other => Err(format!("{} answers for reply {}", other.len(), reply.0).into()),
        }
    }

    fn answers_to(&self, reply: ReplyId) -> usize {
        self.host
            .replies
            .iter()
            .filter(|(r, _)| *r == reply)
            .count()
    }

    /// Starts a pick on `tab` and returns its token (the reply).
    fn pick(&mut self, tab: TabId) -> Res<ReplyId> {
        Ok(self.pending("curtain.pick", json!({ "id": tab.0 }))?)
    }

    /// The page chose an element.
    fn chosen(&mut self, tab: TabId, token: ReplyId, selector: &str, label: &str) -> Res<()> {
        Ok(self.web_event(WebEvent::Picked {
            tab,
            token,
            selector: selector.to_owned(),
            label: label.to_owned(),
        })?)
    }

    /// Every `SetHidden`, in order.
    fn sheets(&self) -> Vec<(Option<TabId>, String, String)> {
        self.web
            .applied
            .iter()
            .filter_map(|e| match e {
                Effect::SetHidden { tab, host, css } => Some((*tab, host.clone(), css.clone())),
                _ => None,
            })
            .collect()
    }

    fn started(&self) -> Vec<(TabId, ReplyId)> {
        self.web
            .applied
            .iter()
            .filter_map(|e| match e {
                Effect::StartPick { tab, token } => Some((*tab, *token)),
                _ => None,
            })
            .collect()
    }

    fn ended(&self) -> Vec<TabId> {
        self.web
            .applied
            .iter()
            .filter_map(|e| match e {
                Effect::EndPick { tab } => Some(*tab),
                _ => None,
            })
            .collect()
    }

    /// The Curtain rows the host was asked to write: (host, selectors).
    fn written(&self) -> Vec<(String, Vec<String>)> {
        self.host
            .persisted
            .iter()
            .filter_map(|r| match r {
                Record::CurtainHost { host, rules } => Some((
                    host.clone(),
                    rules.iter().map(|r| r.selector.clone()).collect(),
                )),
                _ => None,
            })
            .collect()
    }

    fn selectors(&self, host: &str) -> Vec<String> {
        self.state()
            .curtain
            .rules(host)
            .iter()
            .map(|r| r.selector.clone())
            .collect()
    }
}

fn error_code(r: &Result<Value, EngineError>) -> Option<ErrorCode> {
    r.as_ref().err().map(|e| e.code)
}

fn outcome(r: &Result<Value, EngineError>) -> Option<String> {
    r.as_ref()
        .ok()
        .and_then(|v| v["outcome"].as_str().map(str::to_owned))
}

fn url(s: &str) -> Res<SiteUrl> {
    Ok(SiteUrl::parse(s)?)
}

fn rule(selector: &str) -> HiddenRule {
    HiddenRule {
        selector: selector.to_owned(),
        label: String::new(),
        at: Millis(1),
    }
}

// ---- starting a pick --------------------------------------------------------------------------

#[test]
fn pick_waits_with_a_timer_and_installs_the_picker() -> Res<()> {
    let mut w = W::new()?;
    let tab = w.open(SITE)?;
    let navs = w.tab(tab)?.navs;
    let token = w.pick(tab)?;

    // The picker goes into that tab's page under the reply's number, and the same reply carries
    // the timeout: 60 seconds, and nothing else.
    assert_eq!(w.started(), [(tab, token)]);
    let timers: Vec<(u64, ReplyId)> = w
        .web
        .applied
        .iter()
        .filter_map(|e| match e {
            Effect::Timer { after_ms, reply } => Some((*after_ms, *reply)),
            _ => None,
        })
        .collect();
    assert_eq!(timers, [(60_000, token)]);
    // The state keeps what the answer must match.
    let pick = w.state().picks.get(&tab).ok_or("no pick in the state")?;
    assert_eq!(
        (pick.token, pick.host.as_str(), pick.navs),
        (token, SITE_HOST, navs)
    );
    assert_eq!(w.answers_to(token), 0, "nothing is answered yet");
    // Nothing was written or hidden by starting.
    assert!(w.written().is_empty() && w.sheets().is_empty());
    Ok(())
}

#[test]
fn pick_is_refused_where_there_is_nothing_to_hide_on() -> Res<()> {
    let mut w = W::new()?;
    let web = w.open(SITE)?;
    let blank = w.ui("tab.new", json!({}))?;
    let blank: TabId = serde_json::from_value(blank["id"].clone())?;
    let history = w.ui("page.open", json!({ "page": "history" }))?;
    let history: TabId = serde_json::from_value(history["id"].clone())?;
    let hidden = w.ui("page.open", json!({ "page": "hidden" }))?;
    let hidden: TabId = serde_json::from_value(hidden["id"].clone())?;
    let file = w.open("file:///Users/me/a.html")?;
    let about = w.open("about:blank")?;
    let ip6 = w.open("http://[::1]:8080/")?;
    // A reader tab: the article of the first page.
    w.ui("tab.select", json!({ "id": web.0 }))?;

    for (tab, why) in [
        (blank, "a blank tab"),
        (history, "an internal page"),
        (hidden, "the hidden page itself"),
        (file, "a file"),
        (about, "about:blank"),
        (ip6, "a host with no name"),
    ] {
        let out = w.exec("curtain.pick", json!({ "id": tab.0 }), Call::ui());
        assert_eq!(
            out.err().map(|e| e.code),
            Some(ErrorCode::Unavailable),
            "{why}"
        );
    }
    assert_eq!(w.started(), [], "no picker for any of them");
    assert!(w.state().picks.is_empty());
    // A tab that is not there.
    assert_eq!(
        w.exec("curtain.pick", json!({ "id": 999 }), Call::ui())
            .err()
            .map(|e| e.code),
        Some(ErrorCode::NotFound)
    );
    // The command is the window's: a script cannot start a pick.
    assert_eq!(
        w.exec("curtain.pick", json!({ "id": web.0 }), Call::script())
            .err()
            .map(|e| e.code),
        Some(ErrorCode::SurfaceDenied)
    );
    Ok(())
}

/// An article long enough for reading mode to take it.
fn article() -> String {
    let body: String = (1..=4)
        .map(|n| {
            format!(
                "<p>Paragraph number {n} of the article is a sentence of a decent length, written \
                 so that the extractor counts it as prose and the article as an article.</p>"
            )
        })
        .collect();
    format!(
        "{SITE}\n<html><head><title>Story | Site</title></head><body><article><h1>Story</h1>\
         {body}</article></body></html>"
    )
}

#[test]
fn pick_is_refused_for_a_reader_tab() -> Res<()> {
    let mut w = W::new()?;
    let page = w.open(SITE)?;
    let toggle = w.pending("reader.toggle", json!({ "id": page.0 }))?;
    w.web_event(WebEvent::EvalResult {
        reply: toggle,
        value: Ok(article()),
    })?;
    let reader = w
        .state()
        .strip
        .tabs
        .iter()
        .find(|t| t.is_reader())
        .map(|t| t.id)
        .ok_or("no reader tab")?;
    assert!(w.tab(reader)?.life.has_view(), "a reader is a web view");
    let err = w
        .exec("curtain.pick", json!({ "id": reader.0 }), Call::ui())
        .err()
        .ok_or("a reader tab has no page to pick in")?;
    assert_eq!(err.code, ErrorCode::Unavailable);
    assert_eq!(w.started(), []);
    // The page it was made from is fine.
    assert!(w.pick(page).is_ok());
    Ok(())
}

#[test]
fn pick_is_refused_for_a_tab_with_no_view() -> Res<()> {
    let mut w = W::new()?;
    let asleep = w.open("https://asleep.example/")?;
    let _awake = w.open(SITE)?;
    // The first tab is in the background; 16 minutes later the lifecycle puts it to sleep.
    w.clock.advance(16 * 60_000);
    w.ready("tabs.tick", json!({}), Call::internal())?;
    assert_eq!(w.tab(asleep)?.life, Life::Sleeping);
    let err = w
        .exec("curtain.pick", json!({ "id": asleep.0 }), Call::ui())
        .err()
        .ok_or("a sleeping tab has no page to pick in")?;
    assert_eq!(err.code, ErrorCode::Unavailable);
    assert_eq!(w.started(), []);
    Ok(())
}

#[test]
fn pick_is_refused_up_front_when_the_site_is_full() -> Res<()> {
    let mut state = BrowserState::default();
    let rules: Vec<HiddenRule> = (0..MAX_RULES_PER_HOST)
        .map(|n| rule(&format!("#r{n}")))
        .collect();
    state.curtain.set_host(SITE_HOST, rules);
    let mut w = W::with_state(state)?;
    let tab = w.open(SITE)?;
    let out = w.exec("curtain.pick", json!({ "id": tab.0 }), Call::ui());
    let err = out.err().ok_or("a full site starts no pick")?;
    assert_eq!(err.code, ErrorCode::Unavailable);
    assert!(err.message.contains("most hidden items"), "{}", err.message);
    assert_eq!(w.started(), []);
    assert!(w.state().picks.is_empty());
    Ok(())
}

#[test]
fn pick_is_refused_up_front_when_there_are_too_many_sites() -> Res<()> {
    let mut state = BrowserState::default();
    for n in 0..MAX_HOSTS {
        state
            .curtain
            .set_host(&format!("h{n}.test"), vec![rule("#x")]);
    }
    let mut w = W::with_state(state)?;
    let tab = w.open(SITE)?;
    let err = w
        .exec("curtain.pick", json!({ "id": tab.0 }), Call::ui())
        .err()
        .ok_or("a 1,001st site starts no pick")?;
    assert_eq!(err.code, ErrorCode::Unavailable);
    // A site that has rules already may take more.
    let known = w.open("https://h5.test/")?;
    assert!(w.pending("curtain.pick", json!({ "id": known.0 })).is_ok());
    Ok(())
}

// ---- the answer -------------------------------------------------------------------------------

#[test]
fn a_chosen_element_is_hidden_written_and_told_to_the_web_engine() -> Res<()> {
    let mut w = W::new()?;
    let tab = w.open(SITE)?;
    let token = w.pick(tab)?;
    w.chosen(
        tab,
        token,
        "#newsletter",
        "div  Sign up\nfor our newsletter",
    )?;

    // The reply is the pick's: hidden, with the label as it was kept.
    let answer = w.answer(token)?;
    assert_eq!(outcome(&answer).as_deref(), Some("hidden"), "{answer:?}");
    // The rule is the person's, for the page's host, in order.
    assert_eq!(w.selectors(SITE_HOST), ["#newsletter"]);
    let kept = &w.state().curtain.rules(SITE_HOST)[0];
    assert_eq!(kept.label, "div Sign up for our newsletter");
    assert_eq!(kept.at, Millis(1_000));
    // It reaches the disk as the whole row of the host.
    assert_eq!(
        w.written(),
        [(SITE_HOST.to_owned(), vec!["#newsletter".to_owned()])]
    );
    // Every open tab on the host hears of it at once: one sheet for the host.
    assert_eq!(
        w.sheets(),
        [(
            None,
            SITE_HOST.to_owned(),
            "#newsletter{display:none!important}\n".to_owned()
        )]
    );
    // The pick is over, the picker removed itself (the page ended it), and the timer is moot.
    assert!(w.state().picks.is_empty());
    assert_eq!(w.ended(), [], "the page already took the picker away");
    w.web_event(WebEvent::TimerFired { reply: token })?;
    assert_eq!(w.answers_to(token), 1, "a late timer answers nothing twice");

    // A second pick adds to the same host; the sheet carries both, one rule each.
    let again = w.pick(tab)?;
    w.chosen(tab, again, ".promo>p:nth-of-type(2)", "p Buy now")?;
    assert_eq!(
        w.selectors(SITE_HOST),
        ["#newsletter", ".promo>p:nth-of-type(2)"]
    );
    let last = w.sheets().pop().ok_or("no sheet")?;
    assert_eq!(
        last.2,
        "#newsletter{display:none!important}\n.promo>p:nth-of-type(2){display:none!important}\n"
    );
    Ok(())
}

#[test]
fn a_private_tabs_rule_stays_in_that_tab() -> Res<()> {
    let mut w = W::new()?;
    let normal = w.open(SITE)?;
    let private = w.open_private(SITE)?;
    let token = w.pick(private)?;
    w.chosen(private, token, "#secret-marker", "div secret-marker")?;

    // Hidden for that tab, in memory only: nothing was written, the person's list holds nothing
    // of it, and no other tab is told.
    assert_eq!(outcome(&w.answer(token)?).as_deref(), Some("hidden"));
    assert_eq!(w.written(), []);
    assert!(w.state().curtain.is_empty());
    assert_eq!(
        w.sheets(),
        [(
            Some(private),
            SITE_HOST.to_owned(),
            "#secret-marker{display:none!important}\n".to_owned()
        )]
    );
    assert_eq!(w.state().curtain_tabs[&private].rules(SITE_HOST).len(), 1);
    assert!(!w.state().curtain_tabs.contains_key(&normal));
    // Closing the tab takes its rules and tells the web engine to drop them.
    w.ui("tab.close", json!({ "id": private.0 }))?;
    assert!(w.state().curtain_tabs.is_empty());
    let last = w.sheets().pop().ok_or("no sheet")?;
    assert_eq!(last, (Some(private), SITE_HOST.to_owned(), String::new()));
    assert_eq!(w.written(), []);
    Ok(())
}

#[test]
fn a_bench_tabs_rule_is_not_written_either() -> Res<()> {
    let mut w = W::test_world()?;
    let bench = w.open_bench(SITE)?;
    let token = w.pick(bench)?;
    w.chosen(bench, token, "#bench-marker", "div bench-marker")?;
    assert_eq!(outcome(&w.answer(token)?).as_deref(), Some("hidden"));
    assert_eq!(w.written(), []);
    assert!(w.state().curtain.is_empty());
    assert_eq!(w.sheets().first().map(|s| s.0), Some(Some(bench)));
    Ok(())
}

#[test]
fn a_private_tab_also_gets_the_rules_the_person_already_has_for_its_host() -> Res<()> {
    let mut w = W::new()?;
    let normal = w.open(SITE)?;
    let token = w.pick(normal)?;
    w.chosen(normal, token, "#a", "")?;
    let private = w.open_private(SITE)?;
    // The same selector again, in the private tab: it is already hidden there.
    let again = w.pick(private)?;
    w.chosen(private, again, "#a", "")?;
    let answer = w.answer(again)?;
    assert_eq!(
        error_code(&answer),
        Some(ErrorCode::BadParams),
        "{answer:?}"
    );
    assert!(w.state().curtain_tabs.is_empty());
    // Another selector is the private tab's own.
    let other = w.pick(private)?;
    w.chosen(private, other, "#b", "")?;
    assert_eq!(w.selectors(SITE_HOST), ["#a"]);
    assert_eq!(
        w.state().curtain_tabs[&private].rules(SITE_HOST)[0].selector,
        "#b"
    );
    Ok(())
}

#[test]
fn a_duplicate_is_a_no_op_with_a_notice() -> Res<()> {
    let mut w = W::new()?;
    let tab = w.open(SITE)?;
    let token = w.pick(tab)?;
    w.chosen(tab, token, "#ad", "div Ad")?;
    let written = w.written().len();
    let sheets = w.sheets().len();

    let again = w.pick(tab)?;
    w.chosen(tab, again, "#ad", "div Ad")?;
    let answer = w.answer(again)?;
    assert_eq!(error_code(&answer), Some(ErrorCode::BadParams));
    let message = answer.err().map(|e| e.message).unwrap_or_default();
    assert!(message.contains("already hidden"), "{message}");
    // Nothing changed: one rule, no new write, no new sheet, and the pick is over.
    assert_eq!(w.selectors(SITE_HOST), ["#ad"]);
    assert_eq!((w.written().len(), w.sheets().len()), (written, sheets));
    assert!(w.state().picks.is_empty());
    Ok(())
}

#[test]
fn the_201st_rule_is_refused_with_a_notice_and_nothing_changes() -> Res<()> {
    // 199 rules: two picks can both start (there is room for one more), but only one answer fits.
    let mut state = BrowserState::default();
    let rules: Vec<HiddenRule> = (0..MAX_RULES_PER_HOST - 1)
        .map(|n| rule(&format!("#r{n}")))
        .collect();
    state.curtain.set_host(SITE_HOST, rules);
    let mut w = W::with_state(state)?;
    let first = w.open(SITE)?;
    let second = w.open("https://news.example/two")?;
    let pick_first = w.pick(first)?;
    let pick_second = w.pick(second)?;
    w.chosen(second, pick_second, "#the-200th", "")?;
    assert_eq!(w.state().curtain.rules(SITE_HOST).len(), MAX_RULES_PER_HOST);
    let written = w.written().len();
    let sheets = w.sheets().len();

    w.chosen(first, pick_first, "#the-201st", "")?;
    let answer = w.answer(pick_first)?;
    assert_eq!(
        error_code(&answer),
        Some(ErrorCode::Unavailable),
        "{answer:?}"
    );
    let message = answer.err().map(|e| e.message).unwrap_or_default();
    assert!(message.contains("most hidden items"), "{message}");
    assert_eq!(w.state().curtain.rules(SITE_HOST).len(), MAX_RULES_PER_HOST);
    assert!(!w.selectors(SITE_HOST).contains(&"#the-201st".to_owned()));
    assert_eq!((w.written().len(), w.sheets().len()), (written, sheets));
    assert!(w.state().picks.is_empty());
    Ok(())
}

#[test]
fn the_1001st_site_is_refused_with_a_notice_and_nothing_changes() -> Res<()> {
    let mut state = BrowserState::default();
    for n in 0..MAX_HOSTS - 1 {
        state
            .curtain
            .set_host(&format!("h{n}.test"), vec![rule("#x")]);
    }
    let mut w = W::with_state(state)?;
    let a = w.open("https://thousandth.example/")?;
    let b = w.open("https://thousand-and-first.example/")?;
    let pick_a = w.pick(a)?;
    let pick_b = w.pick(b)?;
    w.chosen(a, pick_a, "#a", "")?;
    assert_eq!(w.state().curtain.host_count(), MAX_HOSTS);
    let written = w.written().len();
    w.chosen(b, pick_b, "#b", "")?;
    let answer = w.answer(pick_b)?;
    assert_eq!(
        error_code(&answer),
        Some(ErrorCode::Unavailable),
        "{answer:?}"
    );
    assert_eq!(w.state().curtain.host_count(), MAX_HOSTS);
    assert!(
        w.state()
            .curtain
            .rules("thousand-and-first.example")
            .is_empty()
    );
    assert_eq!(w.written().len(), written);
    Ok(())
}

#[test]
fn the_answer_checks_the_selector_again() -> Res<()> {
    let mut w = W::new()?;
    let tab = w.open(SITE)?;
    for bad in [
        "a{background:url(//evil.test/x)}",
        "body",
        "html>body",
        "a,b",
        "x[href]",
        ":nth-of-type(1)",
        "div>:nth-of-type(1)",
        "",
        "a\\62",
        "div ",
        "*",
        &"a".repeat(513),
        &"a".repeat(1_000_000),
    ] {
        let token = w.pick(tab)?;
        w.chosen(tab, token, bad, "label")?;
        let answer = w.answer(token)?;
        assert!(
            answer.is_err(),
            "{:?}",
            bad.chars().take(30).collect::<String>()
        );
        assert!(w.state().curtain.is_empty());
        assert!(w.state().picks.is_empty());
    }
    assert_eq!(w.written(), []);
    assert_eq!(w.sheets(), []);
    Ok(())
}

#[test]
fn the_answer_checks_the_label_and_cuts_it() -> Res<()> {
    let mut w = W::new()?;
    let tab = w.open(SITE)?;
    let token = w.pick(tab)?;
    // A label of a few thousand characters (the page's text is never trusted to be short) is cut;
    // control characters and markup are text.
    let long = format!("div <b>{}</b>\u{0}\u{202e}", "word ".repeat(500));
    w.chosen(tab, token, "#x", &long)?;
    let kept = &w.state().curtain.rules(SITE_HOST)[0].label;
    assert!(kept.chars().count() <= curtain::MAX_LABEL_CHARS, "{kept}");
    assert!(kept.starts_with("div <b>word word"), "{kept}");
    assert!(!kept.contains('\u{0}') && !kept.contains('\u{202e}'));
    // A label past the boundary's cap (a megabyte) is refused before it is read: the whole answer.
    let token = w.pick(tab)?;
    w.chosen(tab, token, "#y", &"x".repeat(1_000_000))?;
    assert!(w.answer(token)?.is_err());
    assert_eq!(w.selectors(SITE_HOST), ["#x"]);
    Ok(())
}

// ---- stale answers ----------------------------------------------------------------------------

#[test]
fn an_answer_for_a_page_that_moved_on_is_dropped() -> Res<()> {
    let mut w = W::new()?;
    let tab = w.open(SITE)?;
    let token = w.pick(tab)?;
    // The tab goes to another host before the answer.
    w.web_event(WebEvent::Committed {
        tab,
        url: url("https://other.example/")?,
    })?;
    // The pick failed with the page: its reply is answered once, and the state forgot it. A stale
    // pick is `NotFound` (the window says nothing of it), not a refusal.
    assert_eq!(error_code(&w.answer(token)?), Some(ErrorCode::NotFound));
    assert!(w.state().picks.is_empty());
    // The late answer from the old page changes nothing, under either host.
    w.chosen(tab, token, "#late", "div late")?;
    assert!(w.state().curtain.is_empty());
    assert_eq!(w.written(), []);
    assert_eq!(w.sheets(), []);
    assert_eq!(w.answers_to(token), 1);
    Ok(())
}

#[test]
fn an_answer_for_a_reloaded_page_is_dropped_even_on_the_same_host() -> Res<()> {
    let mut w = W::new()?;
    let tab = w.open(SITE)?;
    let token = w.pick(tab)?;
    w.web_event(WebEvent::Committed {
        tab,
        url: url("https://news.example/front")?,
    })?;
    w.chosen(tab, token, "#late", "")?;
    assert!(w.state().curtain.is_empty());
    assert_eq!(w.answers_to(token), 1);
    Ok(())
}

#[test]
fn an_answer_for_a_closed_tab_is_dropped() -> Res<()> {
    let mut w = W::new()?;
    let tab = w.open(SITE)?;
    let keep = w.open("https://keep.example/")?;
    let _ = keep;
    let token = w.pick(tab)?;
    w.ui("tab.close", json!({ "id": tab.0 }))?;
    assert_eq!(error_code(&w.answer(token)?), Some(ErrorCode::NotFound));
    w.chosen(tab, token, "#late", "")?;
    assert!(w.state().curtain.is_empty());
    assert_eq!(w.answers_to(token), 1);
    Ok(())
}

#[test]
fn a_crash_ends_the_pick() -> Res<()> {
    let mut w = W::new()?;
    let tab = w.open(SITE)?;
    let token = w.pick(tab)?;
    w.web_event(WebEvent::ContentCrashed { tab })?;
    assert_eq!(error_code(&w.answer(token)?), Some(ErrorCode::WebEngine));
    assert!(w.state().picks.is_empty());
    w.chosen(tab, token, "#late", "")?;
    assert!(w.state().curtain.is_empty());
    Ok(())
}

#[test]
fn finish_refuses_an_answer_that_is_not_the_pick_it_names() -> Res<()> {
    let mut w = W::new()?;
    let tab = w.open(SITE)?;
    let token = w.pick(tab)?;
    let before = w.state().clone().curtain;
    let events = |w: &W| w.host.persisted.len() + w.web.applied.len();
    let mark = events(&w);
    // A token that is not this pick's, a tab with no pick, and an answer to a pick that began on
    // another page (the guard compares what it captured at the start, whatever the state says).
    for params in [
        json!({ "tab": tab.0, "token": token.0 + 7, "result": { "chosen": { "selector": "#a", "label": "" } } }),
        json!({ "tab": 999, "token": token.0, "result": { "chosen": { "selector": "#a", "label": "" } } }),
        json!({ "tab": tab.0, "token": 0, "result": "cancelled" }),
    ] {
        let out = w.exec("curtain.finish", params, Call::internal());
        assert_eq!(out.err().map(|e| e.code), Some(ErrorCode::NotFound));
    }
    assert_eq!(w.state().curtain, before);
    assert_eq!(
        events(&w),
        mark,
        "a refused finish changes and asks for nothing"
    );
    assert!(
        w.state().picks.contains_key(&tab),
        "the real pick is still on"
    );
    // It is the engine's own command: the window and a script cannot call it.
    for call in [Call::ui(), Call::script()] {
        let out = w.exec(
            "curtain.finish",
            json!({ "tab": tab.0, "token": token.0, "result": "cancelled" }),
            call,
        );
        assert_eq!(out.err().map(|e| e.code), Some(ErrorCode::SurfaceDenied));
    }
    Ok(())
}

#[test]
fn a_pick_whose_view_goes_is_dropped_the_same_way() -> Res<()> {
    // The tab with a pick goes to the background and the lifecycle puts it to sleep: its view, and the
    // picker in it, are gone. The pick is stale like one whose page moved on: `NotFound`, no word.
    let mut w = W::new()?;
    let picking = w.open("https://asleep.example/")?;
    let token = w.pick(picking)?;
    let other = w.open(SITE)?;
    assert_eq!(w.state().strip.selected, Some(other));
    w.clock.advance(16 * 60_000);
    w.ready("tabs.tick", json!({}), Call::internal())?;
    assert_eq!(w.tab(picking)?.life, Life::Sleeping);
    assert_eq!(error_code(&w.answer(token)?), Some(ErrorCode::NotFound));
    assert!(w.state().picks.is_empty());
    Ok(())
}

#[test]
fn a_late_timer_of_an_old_pick_does_not_end_a_newer_one() -> Res<()> {
    let mut w = W::new()?;
    let tab = w.open(SITE)?;
    let old = w.pick(tab)?;
    // Esc ends it; the person picks again.
    w.web_event(WebEvent::PickEnded {
        tab,
        token: old,
        why: PickEnd::Cancelled,
    })?;
    let new = w.pick(tab)?;
    assert_ne!(old, new);
    // The old pick's 60 s timer fires now, late: it answers nothing and ends nothing.
    w.web_event(WebEvent::TimerFired { reply: old })?;
    assert_eq!(
        w.answers_to(old),
        1,
        "the old pick was answered once, by Esc"
    );
    assert_eq!(w.answers_to(new), 0, "the new pick still waits");
    assert_eq!(w.state().picks.get(&tab).map(|p| p.token), Some(new));
    assert_eq!(w.ended(), [], "no picker was taken out of the page");
    // And the new pick still works.
    w.chosen(tab, new, "#fine", "")?;
    assert_eq!(outcome(&w.answer(new)?).as_deref(), Some("hidden"));
    // Its own timer is moot now.
    w.web_event(WebEvent::TimerFired { reply: new })?;
    assert_eq!(w.answers_to(new), 1);
    Ok(())
}

#[test]
fn a_picker_that_could_not_start_leaves_no_pick_behind() -> Res<()> {
    let mut w = W::new()?;
    let tab = w.open(SITE)?;
    // The web engine refuses to start the picker (the view went between the check and the effect).
    w.web.refuse = Some(|e| matches!(e, Effect::StartPick { .. }));
    let failed = w.pick(tab)?;
    assert_eq!(error_code(&w.answer(failed)?), Some(ErrorCode::WebEngine));
    // The state kept no pick: the next press starts one, it does not "cancel" a ghost.
    assert!(w.state().picks.is_empty());
    w.web.refuse = None;
    let next = w.pick(tab)?;
    assert_ne!(next, failed);
    assert_eq!(w.state().picks.get(&tab).map(|p| p.token), Some(next));
    assert_eq!(w.started().last(), Some(&(tab, next)));
    // The refused one's timer, when it fires, changes nothing.
    w.web_event(WebEvent::TimerFired { reply: failed })?;
    assert_eq!(w.state().picks.get(&tab).map(|p| p.token), Some(next));
    assert_eq!(w.answers_to(next), 0);
    Ok(())
}

#[test]
fn without_sheets_nothing_is_picked_and_the_reason_is_honest() -> Res<()> {
    // A web engine that cannot hide by sheet (`Capabilities::host_style_sheets` false, which the app
    // copies into the state): a pick would end with "Hidden." and nothing hidden, so it is refused
    // up front.
    let mut w = W::with_state(BrowserState {
        sheets_missing: true,
        ..BrowserState::default()
    })?;
    let tab = w.open(SITE)?;
    let err = w
        .exec("curtain.pick", json!({ "id": tab.0 }), Call::ui())
        .err()
        .ok_or("a pick with no sheets must be refused")?;
    assert_eq!(err.code, ErrorCode::Unavailable);
    assert!(err.message.contains("cannot hide"), "{}", err.message);
    assert_eq!(w.started(), []);
    assert!(w.state().picks.is_empty());
    // The same engine with sheets picks as before.
    let mut ok = W::new()?;
    let tab = ok.open(SITE)?;
    assert!(ok.pick(tab).is_ok());
    // Task 13 carry-over (Task 17): the bench's way in (`curtain.hideForTest`, a test world) is
    // refused the same way, and keeps no rule.
    let mut test = W::with_state(BrowserState {
        sheets_missing: true,
        world_is_test: true,
        ..BrowserState::default()
    })?;
    let tab = test.open(SITE)?;
    let err = test
        .exec(
            "curtain.hideForTest",
            json!({ "id": tab.0, "selector": "#a" }),
            Call::script(),
        )
        .err()
        .ok_or("a hide with no sheets must be refused")?;
    assert_eq!(err.code, ErrorCode::Unavailable);
    assert!(err.message.contains("cannot hide"), "{}", err.message);
    assert!(test.state().curtain.host_count() == 0);
    Ok(())
}

// ---- Esc, timeout, a second shortcut ---------------------------------------------------------

#[test]
fn esc_ends_the_pick_silently() -> Res<()> {
    let mut w = W::new()?;
    let tab = w.open(SITE)?;
    let token = w.pick(tab)?;
    w.web_event(WebEvent::PickEnded {
        tab,
        token,
        why: PickEnd::Cancelled,
    })?;
    assert_eq!(outcome(&w.answer(token)?).as_deref(), Some("cancelled"));
    assert!(w.state().picks.is_empty());
    assert!(w.state().curtain.is_empty());
    assert_eq!(w.ended(), [], "the page took the picker away itself");
    // The timer that was set for it is moot and answers nothing.
    w.web_event(WebEvent::TimerFired { reply: token })?;
    assert_eq!(w.answers_to(token), 1);
    // And a new pick can start.
    assert!(w.pick(tab).is_ok());
    Ok(())
}

#[test]
fn the_timeout_ends_the_pick_and_takes_the_picker_away() -> Res<()> {
    let mut w = W::new()?;
    let tab = w.open(SITE)?;
    let token = w.pick(tab)?;
    w.web_event(WebEvent::TimerFired { reply: token })?;
    assert_eq!(outcome(&w.answer(token)?).as_deref(), Some("timedOut"));
    assert!(w.state().picks.is_empty());
    // The page still has its picker: the engine takes it away.
    assert_eq!(w.ended(), [tab]);
    assert!(w.state().curtain.is_empty());
    Ok(())
}

#[test]
fn a_page_with_nothing_it_can_name_says_so() -> Res<()> {
    let mut w = W::new()?;
    let tab = w.open(SITE)?;
    let token = w.pick(tab)?;
    w.web_event(WebEvent::PickEnded {
        tab,
        token,
        why: PickEnd::NoSelector,
    })?;
    let answer = w.answer(token)?;
    assert_eq!(error_code(&answer), Some(ErrorCode::Unavailable));
    let message = answer.err().map(|e| e.message).unwrap_or_default();
    assert!(message.contains("cannot be hidden"), "{message}");
    assert!(w.state().picks.is_empty() && w.state().curtain.is_empty());
    // A picker that could not start at all is a failure, not a choice.
    let token = w.pick(tab)?;
    w.web_event(WebEvent::PickEnded {
        tab,
        token,
        why: PickEnd::Failed,
    })?;
    assert_eq!(error_code(&w.answer(token)?), Some(ErrorCode::WebEngine));
    assert!(w.state().picks.is_empty());
    Ok(())
}

#[test]
fn the_shortcut_again_cancels_the_pick() -> Res<()> {
    let mut w = W::new()?;
    let tab = w.open(SITE)?;
    let token = w.pick(tab)?;
    // The second press is answered at once; the first press's reply is answered too, as cancelled.
    let out = w.ui("curtain.pick", json!({ "id": tab.0 }))?;
    assert_eq!(out["outcome"], "cancelled");
    assert_eq!(outcome(&w.answer(token)?).as_deref(), Some("cancelled"));
    assert!(w.state().picks.is_empty());
    assert_eq!(w.ended(), [tab]);
    assert_eq!(w.started(), [(tab, token)], "no second picker started");
    // The timer of the first pick is moot.
    w.web_event(WebEvent::TimerFired { reply: token })?;
    assert_eq!(w.answers_to(token), 1);
    // A third press starts a new pick.
    assert!(w.pick(tab).is_ok());
    Ok(())
}

#[test]
fn one_pick_per_tab_and_each_tab_has_its_own() -> Res<()> {
    let mut w = W::new()?;
    let a = w.open(SITE)?;
    let b = w.open("https://other.example/")?;
    let ta = w.pick(a)?;
    let tb = w.pick(b)?;
    assert_ne!(ta, tb);
    assert_eq!(w.state().picks.len(), 2);
    // An answer carrying the other tab's token is not an answer for this tab.
    w.chosen(a, tb, "#wrong", "")?;
    assert!(w.state().curtain.is_empty());
    assert_eq!(w.state().picks.len(), 2);
    w.chosen(a, ta, "#right", "")?;
    assert_eq!(w.selectors(SITE_HOST), ["#right"]);
    assert_eq!(w.state().picks.len(), 1);
    Ok(())
}

// ---- the list ---------------------------------------------------------------------------------

#[test]
fn list_opens_the_hidden_page_once() -> Res<()> {
    let mut w = W::new()?;
    let first = w.open(SITE)?;
    let page = w.ui("curtain.list", json!({}))?;
    let page: TabId = serde_json::from_value(page["id"].clone())?;
    let tab = w.tab(page)?;
    assert_eq!(tab.life, Life::Internal);
    assert_eq!(
        tab.url.as_ref().map(SiteUrl::as_str),
        Some("emblem://hidden")
    );
    assert_eq!(w.state().strip.selected, Some(page));
    // Select another tab, ask again: the same tab, not a second one.
    w.ui("tab.select", json!({ "id": first.0 }))?;
    let again = w.ui("curtain.list", json!({}))?;
    assert_eq!(serde_json::from_value::<TabId>(again["id"].clone())?, page);
    assert_eq!(
        w.state()
            .strip
            .tabs
            .iter()
            .filter(|t| t.url.as_ref().map(SiteUrl::as_str) == Some("emblem://hidden"))
            .count(),
        1
    );
    // page.open reaches the same tab.
    let via = w.ui("page.open", json!({ "page": "hidden" }))?;
    assert_eq!(serde_json::from_value::<TabId>(via["id"].clone())?, page);
    // It is a drawn page: no web view, ever.
    assert!(w.web.live().iter().all(|t| *t != page));
    // The list is the window's.
    assert_eq!(
        w.exec("curtain.list", json!({}), Call::script())
            .err()
            .map(|e| e.code),
        Some(ErrorCode::SurfaceDenied)
    );
    Ok(())
}

#[test]
fn the_hidden_page_is_never_given_a_web_view() -> Res<()> {
    let mut w = W::new()?;
    let tab = w.open(SITE)?;
    // `tab.navigate` to the page turns the tab into the page, as for history: no web view.
    w.ui(
        "tab.navigate",
        json!({ "id": tab.0, "url": "emblem://hidden" }),
    )?;
    assert_eq!(w.tab(tab)?.life, Life::Internal);
    assert!(w.web.live().is_empty());
    // A pick is not possible on it, and the opener finds it for the list.
    assert_eq!(
        w.exec("curtain.pick", json!({ "id": tab.0 }), Call::ui())
            .err()
            .map(|e| e.code),
        Some(ErrorCode::Unavailable)
    );
    let listed = w.ui("curtain.list", json!({}))?;
    assert_eq!(serde_json::from_value::<TabId>(listed["id"].clone())?, tab);
    Ok(())
}

// ---- remove -----------------------------------------------------------------------------------

fn seeded() -> Res<(W, TabId)> {
    let mut w = W::new()?;
    let tab = w.open(SITE)?;
    for (selector, label) in [("#a", "div A"), ("#b", "div B"), (".c>p", "p C")] {
        let token = w.pick(tab)?;
        w.chosen(tab, token, selector, label)?;
    }
    assert_eq!(w.selectors(SITE_HOST), ["#a", "#b", ".c>p"]);
    Ok((w, tab))
}

#[test]
fn remove_takes_one_rule_and_tells_the_web_engine() -> Res<()> {
    let (mut w, _) = seeded()?;
    let before = w.sheets().len();
    w.ui(
        "curtain.remove",
        json!({ "host": SITE_HOST, "index": 1, "selector": "#b" }),
    )?;
    assert_eq!(w.selectors(SITE_HOST), ["#a", ".c>p"]);
    assert_eq!(
        w.written().last(),
        Some(&(
            SITE_HOST.to_owned(),
            vec!["#a".to_owned(), ".c>p".to_owned()]
        ))
    );
    // Open tabs on the host are updated live: the whole sheet again, without the rule.
    assert_eq!(w.sheets().len(), before + 1);
    assert_eq!(
        w.sheets().pop().map(|s| s.2).unwrap_or_default(),
        "#a{display:none!important}\n.c>p{display:none!important}\n"
    );
    Ok(())
}

#[test]
fn the_last_rule_of_a_host_takes_its_row_with_it() -> Res<()> {
    let (mut w, _) = seeded()?;
    for (index, selector) in [(0, "#a"), (0, "#b"), (0, ".c>p")] {
        w.ui(
            "curtain.remove",
            json!({ "host": SITE_HOST, "index": index, "selector": selector }),
        )?;
    }
    assert!(w.state().curtain.is_empty());
    // The row is written as empty (the store deletes it) and the sheet is empty (the web engine
    // keeps nothing for the host).
    assert_eq!(w.written().last(), Some(&(SITE_HOST.to_owned(), vec![])));
    assert_eq!(
        w.sheets().pop(),
        Some((None, SITE_HOST.to_owned(), String::new()))
    );
    Ok(())
}

#[test]
fn remove_with_a_stale_index_is_a_no_op_with_a_notice() -> Res<()> {
    let (mut w, _) = seeded()?;
    // Another removal moved the list: index 2 is `.c>p` now at 1. The person's row still says
    // index 2 and `.c>p`.
    w.ui(
        "curtain.remove",
        json!({ "host": SITE_HOST, "index": 0, "selector": "#a" }),
    )?;
    let mark = (w.host.persisted.len(), w.sheets().len());
    for (index, selector) in [(2, ".c>p"), (0, ".c>p"), (1, "#b"), (9, "#b")] {
        let out = w.ui(
            "curtain.remove",
            json!({ "host": SITE_HOST, "index": index, "selector": selector }),
        );
        let err = out.err().ok_or("a stale remove must not run")?;
        assert_eq!(err.code, ErrorCode::NotFound, "{index} {selector}");
        assert!(err.message.contains("already gone"), "{}", err.message);
    }
    // Nothing was removed, written or sent.
    assert_eq!(w.selectors(SITE_HOST), ["#b", ".c>p"]);
    assert_eq!((w.host.persisted.len(), w.sheets().len()), mark);
    // A site with no rules is the same.
    let out = w.ui(
        "curtain.remove",
        json!({ "host": "nothing.example", "index": 0, "selector": "#a" }),
    );
    assert_eq!(out.err().map(|e| e.code), Some(ErrorCode::NotFound));
    Ok(())
}

#[test]
fn remove_checks_what_it_is_given() -> Res<()> {
    let (mut w, _) = seeded()?;
    for params in [
        json!({ "host": "Not A Host", "index": 0, "selector": "#a" }),
        json!({ "host": "", "index": 0, "selector": "#a" }),
        json!({ "host": SITE_HOST, "index": -1, "selector": "#a" }),
        json!({ "host": SITE_HOST, "index": 0 }),
        json!({ "host": SITE_HOST, "index": 0, "selector": "#a", "extra": 1 }),
    ] {
        assert_eq!(
            w.ui("curtain.remove", params).err().map(|e| e.code),
            Some(ErrorCode::BadParams)
        );
    }
    // A megabyte selector is refused on its length, never compared.
    let huge = "a".repeat(1_000_000);
    let out = w.ui(
        "curtain.remove",
        json!({ "host": SITE_HOST, "index": 0, "selector": huge }),
    );
    assert!(out.is_err());
    assert_eq!(w.selectors(SITE_HOST), ["#a", "#b", ".c>p"]);
    // The command is the window's.
    assert_eq!(
        w.exec(
            "curtain.remove",
            json!({ "host": SITE_HOST, "index": 0, "selector": "#a" }),
            Call::script()
        )
        .err()
        .map(|e| e.code),
        Some(ErrorCode::SurfaceDenied)
    );
    Ok(())
}

// ---- the start of a run and the follow-the-host effects ---------------------------------------

#[test]
fn sync_tells_the_web_engine_every_host_before_the_first_page() -> Res<()> {
    let mut state = BrowserState::default();
    state
        .curtain
        .set_host("a.test", vec![rule("#a1"), rule("#a2")]);
    state.curtain.set_host("b.test", vec![rule(".b")]);
    let mut w = W::with_state(state)?;
    w.ready("curtain.sync", json!({}), Call::internal())?;
    assert_eq!(
        w.sheets(),
        [
            (
                None,
                "a.test".to_owned(),
                "#a1{display:none!important}\n#a2{display:none!important}\n".to_owned()
            ),
            (
                None,
                "b.test".to_owned(),
                ".b{display:none!important}\n".to_owned()
            ),
        ]
    );
    // Only the engine's own wiring runs it.
    for call in [Call::ui(), Call::script()] {
        assert_eq!(
            w.exec("curtain.sync", json!({}), call)
                .err()
                .map(|e| e.code),
            Some(ErrorCode::SurfaceDenied)
        );
    }
    // With nothing hidden anywhere it sends nothing.
    let mut empty = W::new()?;
    empty.ready("curtain.sync", json!({}), Call::internal())?;
    assert_eq!(empty.sheets(), []);
    Ok(())
}

#[test]
fn a_site_is_told_by_host_so_another_host_has_its_own_sheet() -> Res<()> {
    // `www.` is another host, and a port is not part of it: the sheet is keyed by exactly the host
    // the picker's page had when the pick began.
    let mut w = W::new()?;
    let bare = w.open("https://example.com:8443/a")?;
    let www = w.open("https://www.example.com/")?;
    for (tab, selector) in [(bare, "#bare"), (www, "#www")] {
        let token = w.pick(tab)?;
        w.chosen(tab, token, selector, "")?;
    }
    let hosts: Vec<String> = w.sheets().into_iter().map(|s| s.1).collect();
    assert_eq!(hosts, ["example.com", "www.example.com"]);
    assert_eq!(w.selectors("example.com"), ["#bare"]);
    assert_eq!(w.selectors("www.example.com"), ["#www"]);
    Ok(())
}

// ---- the bench's way in (test worlds only) ---------------------------------------------------

#[test]
fn hide_for_test_is_the_picker_answer_without_the_picker() -> Res<()> {
    let mut w = W::test_world()?;
    let tab = w.open_bench(SITE)?;
    let out = w.ready(
        "curtain.hideForTest",
        json!({ "id": tab.0, "selector": "#ad", "label": "div Ad" }),
        Call::script(),
    )?;
    assert_eq!(out["outcome"], "hidden");
    // A bench tab's rule is kept in the tab, as when the picker chose it.
    assert!(w.state().curtain.is_empty());
    assert_eq!(w.written(), []);
    // The same call is checked like the picker's answer.
    let bad = w.ready(
        "curtain.hideForTest",
        json!({ "id": tab.0, "selector": "a{}", "label": "" }),
        Call::script(),
    );
    assert_eq!(bad.err().map(|e| e.code), Some(ErrorCode::BadParams));
    // A real world refuses it, on every path.
    let mut real = W::new()?;
    let real_tab = real.open(SITE)?;
    let out = real.exec(
        "curtain.hideForTest",
        json!({ "id": real_tab.0, "selector": "#ad", "label": "" }),
        Call::script(),
    );
    assert_eq!(out.err().map(|e| e.code), Some(ErrorCode::Unavailable));
    assert!(real.state().curtain.is_empty());
    Ok(())
}

#[test]
fn a_normal_tab_hidden_for_test_is_written_like_a_picked_one() -> Res<()> {
    // The window's tab in a test world (the app's own tab): `curtain.hideForTest` on a script
    // call names it. The rule is the person's, for the host.
    let mut w = W::test_world()?;
    let tab = w.open(SITE)?;
    w.ready(
        "curtain.hideForTest",
        json!({ "id": tab.0, "selector": "#ad", "label": "" }),
        Call::script(),
    )?;
    assert_eq!(w.selectors(SITE_HOST), ["#ad"]);
    assert_eq!(w.written().len(), 1);
    Ok(())
}

#[test]
fn finish_checks_the_page_against_what_the_pick_captured() -> Res<()> {
    // The state cannot be put in these shapes through events (a navigation ends the pick), so it is
    // made by hand: the guard in `curtain.finish` compares what the pick captured with the tab as it
    // is, whatever else holds, and drops a mismatch.
    let tab_at = |url: &str, navs: u32, life: Life| -> Res<Tab> {
        let mut tab = Tab::new(TabId(1), Millis(0));
        tab.url = Some(SiteUrl::parse(url)?);
        tab.navs = navs;
        tab.life = life;
        tab.surface = life.has_view().then_some(emblem_primitives::SurfaceId(1));
        Ok(tab)
    };
    let pick = |host: &str, navs: u32| curtain::PendingPick {
        token: ReplyId(5),
        host: host.to_owned(),
        navs,
    };
    let cases = [
        // (the tab now, what the pick captured, why it is stale)
        (
            tab_at(SITE, 4, Life::Active)?,
            pick(SITE_HOST, 3),
            "another navigation (navs)",
        ),
        (
            tab_at("https://other.example/", 3, Life::Active)?,
            pick(SITE_HOST, 3),
            "another host",
        ),
        (
            tab_at(SITE, 3, Life::Sleeping)?,
            pick(SITE_HOST, 3),
            "no view any more",
        ),
    ];
    for (tab, captured, why) in cases {
        let mut state = BrowserState::default();
        state.strip.tabs.push(tab);
        state.strip.selected = Some(TabId(1));
        state.picks.insert(TabId(1), captured);
        let mut engine = Engine::new(
            Registry::build(cmds::all())?,
            state,
            Arc::new(FakeClock::new(0)),
        );
        let (mut web, mut host) = (FakeWeb::new(), FakeHost::new());
        let out = engine.execute(
            "curtain.finish",
            json!({ "tab": 1, "token": 5, "result": { "chosen": { "selector": "#late", "label": "" } } }),
            Call::internal(),
            &mut web,
            &mut host,
        );
        assert_eq!(
            out.err().map(|e| e.code),
            Some(ErrorCode::NotFound),
            "{why}"
        );
        assert!(engine.snapshot().curtain.is_empty(), "{why}");
        assert!(host.persisted.is_empty() && web.applied.is_empty(), "{why}");
    }
    // Control: the same state with the page as it was is accepted.
    let mut state = BrowserState::default();
    state.strip.tabs.push(tab_at(SITE, 3, Life::Active)?);
    state.strip.selected = Some(TabId(1));
    state.picks.insert(TabId(1), pick(SITE_HOST, 3));
    let mut engine = Engine::new(
        Registry::build(cmds::all())?,
        state,
        Arc::new(FakeClock::new(0)),
    );
    let (mut web, mut host) = (FakeWeb::new(), FakeHost::new());
    let out = engine.execute(
        "curtain.finish",
        json!({ "tab": 1, "token": 5, "result": { "chosen": { "selector": "#ok", "label": "" } } }),
        Call::internal(),
        &mut web,
        &mut host,
    );
    assert!(out.is_ok(), "{out:?}");
    assert_eq!(engine.snapshot().curtain.rules(SITE_HOST).len(), 1);
    Ok(())
}
