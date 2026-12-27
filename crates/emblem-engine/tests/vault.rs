//! Passwords (P4 Stream B) through `Engine::execute` and `Engine::on_web_event`, with the real
//! registry and the fakes of `emblem-testkit`: the offer list and `vault.fill`'s five checks (R7),
//! the sign-in tracker (save only after it worked), the private-tab wall of the engine (R4), the
//! gesture on every change (R3), the flag, the one timer, the test-world probe, and that no
//! password, and no username outside the places allowed, reaches a reply, an effect's or an
//! event's `Debug`, or the probe.

use std::error::Error;
use std::sync::Arc;

use emblem_blueprint::Settings;
use emblem_domain::vault::{
    CLICK_GUARD_MS, FieldKind, HOLD_MAX_MS, PageRect, SENT_WINDOW_MS, SETTLE_MS, SavePrompt, Site,
    VaultState,
};
use emblem_domain::{BrowserState, Event};
use emblem_engine::{Access, Call, Effect, Engine, EngineError, Outcome, Registry, WebEvent, cmds};
use emblem_primitives::{
    ErrorCode, HoldId, LoginId, Millis, PadId, ReplyId, SecretRef, SiteUrl, TabId, Username,
};
use emblem_store::Record;
use emblem_testkit::{
    FakeClock, FakeHost, FakeWeb, sign_in_checked, sign_in_field, sign_in_field_left,
    sign_in_forms_gone, sign_in_name, sign_in_refused, sign_in_sent,
};
use serde_json::{Value, json};

type Res<T> = Result<T, Box<dyn Error>>;

const PAGE: &str = "https://example.com/login";
const SITE: &str = "https://example.com";
/// The username of the leak test: it may be in the state, `vault.indexLoaded`'s params and the
/// `VaultSave`/`VaultEdit` effects, nowhere else.
const USER_MARK: &str = "t4-user-UNIQUE";
/// What the leak test's hold stands for: the engine never sees it, and it must be nowhere.
const PASS_MARK: &str = "Throwaway-Pass-UNIQUE";

struct W {
    engine: Engine,
    web: FakeWeb,
    host: FakeHost,
    clock: Arc<FakeClock>,
    /// Every answer the engine gave, for the leak test.
    answers: Vec<String>,
}

impl W {
    /// The flag on, a web engine that can fill, a real world (not a test one) unless `test`.
    fn on(test: bool) -> Res<W> {
        let mut settings = Settings::default();
        settings.flags.passwords = true;
        W::with_state(BrowserState {
            settings,
            has_sign_in_forms: true,
            world_is_test: test,
            ..BrowserState::default()
        })
    }

    fn off() -> Res<W> {
        W::with_state(BrowserState {
            has_sign_in_forms: true,
            ..BrowserState::default()
        })
    }

    fn with_state(state: BrowserState) -> Res<W> {
        let clock = Arc::new(FakeClock::new(1_000_000));
        Ok(W {
            engine: Engine::new(Registry::build(cmds::all())?, state, clock.clone()),
            web: FakeWeb::new(),
            host: FakeHost::new(),
            clock,
            answers: Vec::new(),
        })
    }

    fn state(&self) -> &BrowserState {
        self.engine.snapshot()
    }

    fn vault(&self) -> &VaultState {
        &self.state().vault
    }

    fn exec(&mut self, id: &str, params: Value, call: Call) -> Result<Value, EngineError> {
        let out = self
            .engine
            .execute(id, params, call, &mut self.web, &mut self.host);
        self.answers.push(format!("{out:?}"));
        match out? {
            Outcome::Ready(v) => {
                self.answers.push(v.to_string());
                Ok(v)
            }
            Outcome::Pending(r) => Err(EngineError::new(
                ErrorCode::Internal,
                format!("unexpected Pending({})", r.0),
            )),
        }
    }

    fn ui(&mut self, id: &str, params: Value) -> Result<Value, EngineError> {
        self.exec(id, params, Call::ui())
    }

    fn press(&mut self, id: &str, params: Value) -> Result<Value, EngineError> {
        self.exec(id, params, Call::ui_with_gesture())
    }

    fn internal(&mut self, id: &str, params: Value) -> Result<Value, EngineError> {
        self.exec(id, params, Call::internal())
    }

    fn ev(&mut self, e: WebEvent) -> Res<()> {
        self.engine.on_web_event(e, &mut self.web, &mut self.host)?;
        Ok(())
    }

    /// A tab on `url` (the selected one), private or not.
    fn open(&mut self, url: &str, private: bool) -> Res<TabId> {
        let out = self.ui("tab.new", json!({ "url": url, "private": private }))?;
        Ok(serde_json::from_value(out["id"].clone())?)
    }

    fn index(&mut self, entries: Value) -> Res<()> {
        self.internal("vault.indexLoaded", json!({ "entries": entries }))?;
        Ok(())
    }

    /// The effects since `from` (an index in `web.applied`).
    fn since(&self, from: usize) -> &[Effect] {
        &self.web.applied[from..]
    }

    fn mark(&self) -> usize {
        self.web.applied.len()
    }

    fn probe(&mut self) -> Res<Value> {
        Ok(self.exec("window.probe", json!({}), Call::script())?)
    }
}

fn url(s: &str) -> Res<SiteUrl> {
    Ok(SiteUrl::parse(s)?)
}

fn user(s: &str) -> Res<Username> {
    Ok(Username::new(s).ok_or("a username")?)
}

fn site(s: &str) -> Res<Site> {
    Ok(Site::parse(s).ok_or("a site")?)
}

fn one_saved(id: u64, site: &str, user: &str) -> Value {
    json!([{ "id": id, "site": site, "user": user, "lastUsedS": null }])
}

fn drops(effects: &[Effect]) -> Vec<HoldId> {
    effects
        .iter()
        .filter_map(|e| match e {
            Effect::VaultDropHold { hold } => Some(*hold),
            _ => None,
        })
        .collect()
}

fn checks(effects: &[Effect]) -> usize {
    effects
        .iter()
        .filter(|e| matches!(e, Effect::VaultCheckSignIn { .. }))
        .count()
}

/// A tab on `PAGE` with one saved sign-in (1, `t4-user`) and its offer up for a password box.
fn offered() -> Res<(W, TabId)> {
    let mut w = W::on(false)?;
    let tab = w.open(PAGE, false)?;
    w.index(one_saved(1, SITE, "t4-user"))?;
    w.ev(sign_in_field(tab, url(PAGE)?, FieldKind::Password, true))?;
    if w.vault().offer.is_none() {
        return Err("no offer".into());
    }
    Ok((w, tab))
}

/// A sign-in sent from `tab` on `page` as `name`, held as `hold`.
fn send(w: &mut W, tab: TabId, page: &str, name: &str, hold: u64) -> Res<()> {
    w.ev(sign_in_sent(tab, url(page)?, user(name)?, HoldId(hold)))
}

fn commit(w: &mut W, tab: TabId, to: &str) -> Res<()> {
    w.ev(WebEvent::Committed { tab, url: url(to)? })
}

// ---- vault.fill (R7) ----------------------------------------------------------------------------

#[test]
fn fill_needs_a_gesture() -> Res<()> {
    let (mut w, _) = offered()?;
    w.clock.advance(CLICK_GUARD_MS);
    let got = w.ui("vault.fill", json!({ "login": 1 }));
    assert_eq!(got.err().map(|e| e.code), Some(ErrorCode::GestureRequired));
    w.press("vault.fill", json!({ "login": 1 }))?;
    Ok(())
}

#[test]
fn fill_waits_out_the_click_guard() -> Res<()> {
    let (mut w, tab) = offered()?;
    w.clock.advance(CLICK_GUARD_MS - 1);
    let early = w.press("vault.fill", json!({ "login": 1 }));
    assert_eq!(early.err().map(|e| e.code), Some(ErrorCode::Unavailable));
    assert!(w.vault().offer.is_some());
    w.clock.advance(1);
    let from = w.mark();
    w.press("vault.fill", json!({ "login": 1 }))?;
    assert_eq!(
        w.since(from),
        [Effect::VaultFill {
            tab,
            site: site(SITE)?,
            login: LoginId(1),
            name_only: false,
        }]
    );
    assert!(w.vault().offer.is_none(), "the offer closes");
    Ok(())
}

#[test]
fn an_offer_that_moved_re_arms_the_guard() -> Res<()> {
    let (mut w, tab) = offered()?;
    w.clock.advance(CLICK_GUARD_MS - 100);
    w.ev(WebEvent::SignInField {
        tab,
        page: url(PAGE)?,
        kind: FieldKind::Password,
        wide: true,
        rect: PageRect {
            x: 20.0,
            y: 300.0,
            w: 240.0,
            h: 28.0,
        },
    })?;
    w.clock.advance(200);
    let moved = w.press("vault.fill", json!({ "login": 1 }));
    assert_eq!(moved.err().map(|e| e.code), Some(ErrorCode::Unavailable));
    // The same field at the same place does not re-arm it.
    w.ev(WebEvent::SignInField {
        tab,
        page: url(PAGE)?,
        kind: FieldKind::Password,
        wide: true,
        rect: PageRect {
            x: 20.0,
            y: 300.0,
            w: 240.0,
            h: 28.0,
        },
    })?;
    w.clock.advance(CLICK_GUARD_MS - 200);
    w.press("vault.fill", json!({ "login": 1 }))?;
    Ok(())
}

#[test]
fn fill_refuses_a_tab_no_longer_on_the_offers_site() -> Res<()> {
    let (mut w, _) = offered()?;
    w.clock.advance(CLICK_GUARD_MS);
    // An address change that is no new document yet (the offer is still up).
    w.ui("tab.navigate", json!({ "url": "https://evil.example/" }))?;
    assert!(w.vault().offer.is_some());
    let from = w.mark();
    let got = w.press("vault.fill", json!({ "login": 1 }));
    assert_eq!(got.err().map(|e| e.code), Some(ErrorCode::Unavailable));
    assert!(
        !w.since(from)
            .iter()
            .any(|e| matches!(e, Effect::VaultFill { .. }))
    );
    Ok(())
}

#[test]
fn fill_refuses_a_login_the_offer_does_not_list_and_no_offer() -> Res<()> {
    let (mut w, tab) = offered()?;
    w.clock.advance(CLICK_GUARD_MS);
    let got = w.press("vault.fill", json!({ "login": 2 }));
    assert_eq!(got.err().map(|e| e.code), Some(ErrorCode::BadParams));
    let other = w.open("https://example.com/other", false)?;
    let got = w.press("vault.fill", json!({ "tab": other.0, "login": 1 }));
    assert_eq!(got.err().map(|e| e.code), Some(ErrorCode::Unavailable));
    let got = w.press("vault.fill", json!({ "tab": tab.0, "login": 1 }));
    assert_eq!(
        got.err().map(|e| e.code),
        Some(ErrorCode::Unavailable),
        "its offer went on select"
    );
    Ok(())
}

#[test]
fn an_offer_closes_on_commit_field_left_select_and_close() -> Res<()> {
    let (mut w, tab) = offered()?;
    commit(&mut w, tab, "https://example.com/next")?;
    assert!(w.vault().offer.is_none(), "a commit");
    w.clock.advance(CLICK_GUARD_MS);
    let got = w.press("vault.fill", json!({ "login": 1 }));
    assert_eq!(got.err().map(|e| e.code), Some(ErrorCode::Unavailable));

    w.ev(sign_in_field(
        tab,
        url("https://example.com/next")?,
        FieldKind::Password,
        true,
    ))?;
    assert!(w.vault().offer.is_some());
    w.ev(sign_in_field_left(tab))?;
    assert!(w.vault().offer.is_none(), "the field left");

    w.ev(sign_in_field(
        tab,
        url("https://example.com/next")?,
        FieldKind::Password,
        true,
    ))?;
    w.open("https://example.org/", false)?;
    assert!(w.vault().offer.is_none(), "another tab selected");

    w.ui("tab.select", json!({ "id": tab.0 }))?;
    w.ev(sign_in_field(
        tab,
        url("https://example.com/next")?,
        FieldKind::Password,
        true,
    ))?;
    assert!(w.vault().offer.is_some());
    w.ui("tab.close", json!({ "id": tab.0 }))?;
    assert!(w.vault().offer.is_none(), "the tab closed");
    Ok(())
}

#[test]
fn a_first_step_name_box_fills_the_name_only_and_closeoffer_closes() -> Res<()> {
    let mut w = W::on(false)?;
    let tab = w.open(PAGE, false)?;
    w.index(one_saved(1, SITE, "t4-user"))?;
    w.ev(sign_in_field(
        tab,
        url(PAGE)?,
        FieldKind::FirstStepName,
        false,
    ))?;
    w.clock.advance(CLICK_GUARD_MS);
    let from = w.mark();
    w.press("vault.fill", json!({ "login": 1 }))?;
    assert!(matches!(
        w.since(from),
        [Effect::VaultFill {
            name_only: true,
            ..
        }]
    ));
    w.ev(sign_in_field(tab, url(PAGE)?, FieldKind::Password, true))?;
    w.ui("vault.closeOffer", json!({}))?;
    assert!(w.vault().offer.is_none());
    Ok(())
}

#[test]
fn the_index_is_loaded_once_and_then_the_waiting_field_gets_its_offer() -> Res<()> {
    let mut w = W::on(false)?;
    let tab = w.open(PAGE, false)?;
    let from = w.mark();
    w.ev(sign_in_field(tab, url(PAGE)?, FieldKind::Password, true))?;
    w.ev(sign_in_field(tab, url(PAGE)?, FieldKind::Username, true))?;
    let loads = w
        .since(from)
        .iter()
        .filter(|e| matches!(e, Effect::VaultLoadIndex))
        .count();
    assert_eq!(loads, 1);
    assert!(w.vault().pending_field.is_some());
    w.index(one_saved(1, SITE, "t4-user"))?;
    let offer = w.vault().offer.clone().ok_or("an offer")?;
    assert_eq!(offer.kind, FieldKind::Username);
    assert_eq!(offer.offers.exact, [LoginId(1)]);
    assert!(w.vault().pending_field.is_none());
    // Nothing offered (another site): nothing shown.
    let other = w.open("https://example.org/login", false)?;
    w.ev(sign_in_field(
        other,
        url("https://example.org/login")?,
        FieldKind::Password,
        true,
    ))?;
    assert!(w.vault().offer.is_none());
    // `vault.load` with the index loaded: nothing to do.
    let from = w.mark();
    w.ui("vault.load", json!({}))?;
    assert!(w.since(from).is_empty());
    Ok(())
}

// ---- the tracker: save only after it worked ---------------------------------------------------

fn prompts(w: &W) -> Option<&SavePrompt> {
    w.vault().prompt.as_ref()
}

#[test]
fn a_send_with_no_sign_that_it_worked_never_prompts() -> Res<()> {
    let mut w = W::on(false)?;
    let tab = w.open(PAGE, false)?;
    w.index(json!([]))?;
    send(&mut w, tab, PAGE, "t4-user", 7)?;
    assert!(prompts(&w).is_none(), "a send alone");
    commit(&mut w, tab, "https://example.com/home")?;
    assert!(prompts(&w).is_none(), "a commit alone: a check, no prompt");
    assert!(checks(&w.web.applied) >= 1);
    w.ev(sign_in_checked(tab, HoldId(7), true))?;
    assert!(prompts(&w).is_none(), "a password box still there");
    w.ev(sign_in_checked(tab, HoldId(7), false))?;
    assert!(prompts(&w).is_some(), "then it worked");
    Ok(())
}

#[test]
fn a_box_still_there_is_dropped_at_the_end_of_the_window() -> Res<()> {
    let mut w = W::on(false)?;
    let tab = w.open(PAGE, false)?;
    w.index(json!([]))?;
    send(&mut w, tab, PAGE, "t4-user", 7)?;
    w.ev(sign_in_checked(tab, HoldId(7), true))?;
    let timer = w
        .web
        .applied
        .iter()
        .rev()
        .find_map(|e| match e {
            Effect::Timer { after_ms, reply } => Some((*after_ms, *reply)),
            _ => None,
        })
        .ok_or("a timer")?;
    assert_eq!(timer.0, SENT_WINDOW_MS);
    w.clock.advance(SENT_WINDOW_MS);
    let from = w.mark();
    w.ev(WebEvent::TimerFired { reply: timer.1 })?;
    assert_eq!(drops(w.since(from)), [HoldId(7)]);
    assert!(w.vault().signin.holds().is_empty());
    assert!(
        !w.since(from)
            .iter()
            .any(|e| matches!(e, Effect::Timer { .. })),
        "nothing pending: no timer"
    );
    w.ev(sign_in_checked(tab, HoldId(7), false))?;
    assert!(prompts(&w).is_none());
    Ok(())
}

#[test]
fn a_prompt_after_45_s_is_never_shown() -> Res<()> {
    let mut w = W::on(false)?;
    let tab = w.open(PAGE, false)?;
    w.index(json!([]))?;
    send(&mut w, tab, PAGE, "t4-user", 7)?;
    commit(&mut w, tab, "https://example.com/home")?;
    w.clock.advance(SENT_WINDOW_MS);
    let from = w.mark();
    w.ev(sign_in_checked(tab, HoldId(7), false))?;
    assert!(prompts(&w).is_none());
    assert_eq!(drops(w.since(from)), [HoldId(7)]);
    Ok(())
}

#[test]
fn a_never_site_gives_no_prompt() -> Res<()> {
    let mut w = W::on(false)?;
    let tab = w.open(PAGE, false)?;
    w.index(json!([]))?;
    send(&mut w, tab, PAGE, "t4-user", 7)?;
    commit(&mut w, tab, "https://example.com/home")?;
    w.ev(sign_in_checked(tab, HoldId(7), false))?;
    w.press("vault.answerPrompt", json!({ "answer": "never" }))?;
    assert!(w.vault().never.contains(SITE));
    assert!(
        w.host
            .persisted
            .iter()
            .any(|r| matches!(r, Record::VaultNever(doc) if doc.sites == [SITE.to_owned()]))
    );
    commit(&mut w, tab, PAGE)?;
    let from = w.mark();
    send(&mut w, tab, PAGE, "t4-user", 8)?;
    assert_eq!(drops(w.since(from)), [HoldId(8)]);
    commit(&mut w, tab, "https://example.com/home")?;
    w.ev(sign_in_checked(tab, HoldId(8), false))?;
    assert!(prompts(&w).is_none());
    w.press("vault.removeNever", json!({ "site": SITE }))?;
    assert!(w.vault().never.is_empty());
    Ok(())
}

#[test]
fn the_same_password_compares_and_then_nothing() -> Res<()> {
    let mut w = W::on(false)?;
    let tab = w.open(PAGE, false)?;
    w.index(one_saved(4, SITE, "t4-user"))?;
    send(&mut w, tab, PAGE, "t4-user", 7)?;
    commit(&mut w, tab, "https://example.com/home")?;
    let from = w.mark();
    w.ev(sign_in_checked(tab, HoldId(7), false))?;
    assert_eq!(
        w.since(from)
            .iter()
            .filter(|e| matches!(e, Effect::VaultCompare { .. }))
            .collect::<Vec<_>>(),
        [&Effect::VaultCompare {
            hold: HoldId(7),
            login: LoginId(4)
        }]
    );
    assert!(prompts(&w).is_none());
    let from = w.mark();
    w.internal("vault.compared", json!({ "hold": 7, "same": true }))?;
    assert!(prompts(&w).is_none());
    assert_eq!(drops(w.since(from)), [HoldId(7)]);

    // Another password: "Update password?", saved over login 4.
    send(&mut w, tab, PAGE, "t4-user", 8)?;
    commit(&mut w, tab, "https://example.com/home")?;
    w.ev(sign_in_checked(tab, HoldId(8), false))?;
    w.internal("vault.compared", json!({ "hold": 8, "same": false }))?;
    assert_eq!(prompts(&w).and_then(|p| p.update_of), Some(LoginId(4)));
    let from = w.mark();
    w.press("vault.answerPrompt", json!({ "answer": "save" }))?;
    assert_eq!(
        w.since(from),
        [Effect::VaultSave {
            secret: SecretRef::Hold(HoldId(8)),
            site: site(SITE)?,
            user: user("t4-user")?,
            replace: Some(LoginId(4)),
        }]
    );
    assert!(prompts(&w).is_none());
    Ok(())
}

#[test]
fn an_sso_redirect_saves_for_the_send_time_site() -> Res<()> {
    let mut w = W::on(false)?;
    let tab = w.open("https://accounts.example.com/signin", false)?;
    w.index(json!([]))?;
    send(
        &mut w,
        tab,
        "https://accounts.example.com/signin",
        "t4-user",
        7,
    )?;
    commit(&mut w, tab, "https://mail.example.com/inbox")?;
    w.ev(sign_in_checked(tab, HoldId(7), false))?;
    assert_eq!(
        prompts(&w).map(|p| p.site.text()).as_deref(),
        Some("https://accounts.example.com")
    );
    let from = w.mark();
    w.press("vault.answerPrompt", json!({ "answer": "save" }))?;
    assert!(matches!(
        w.since(from),
        [Effect::VaultSave { site: s, replace: None, .. }] if s.text() == "https://accounts.example.com"
    ));
    Ok(())
}

#[test]
fn a_first_step_name_crosses_to_the_second_step_on_the_same_domain_only() -> Res<()> {
    let mut w = W::on(false)?;
    let tab = w.open("https://login.example.com/", false)?;
    w.index(json!([]))?;
    w.ev(sign_in_name(
        tab,
        url("https://login.example.com/")?,
        user("t4-user")?,
    ))?;
    commit(&mut w, tab, "https://auth.example.com/password")?;
    send(&mut w, tab, "https://auth.example.com/password", "", 7)?;
    commit(&mut w, tab, "https://example.com/home")?;
    w.ev(sign_in_checked(tab, HoldId(7), false))?;
    assert_eq!(prompts(&w).map(|p| p.user.as_str()), Some("t4-user"));
    w.press("vault.answerPrompt", json!({ "answer": "notNow" }))?;

    // From another registrable domain: not used. (Each report comes from the page the tab is on:
    // one from another site is not the tab's at all, review H1.)
    commit(&mut w, tab, "https://login.other.org/")?;
    w.ev(sign_in_name(
        tab,
        url("https://login.other.org/")?,
        user("t4-user")?,
    ))?;
    commit(&mut w, tab, "https://example.com/password")?;
    send(&mut w, tab, "https://example.com/password", "", 8)?;
    commit(&mut w, tab, "https://example.com/home")?;
    w.ev(sign_in_checked(tab, HoldId(8), false))?;
    assert_eq!(prompts(&w).map(|p| p.user.as_str()), Some(""));
    w.press("vault.answerPrompt", json!({ "answer": "notNow" }))?;

    // Older than five minutes: not used.
    commit(&mut w, tab, "https://login.example.com/")?;
    w.ev(sign_in_name(
        tab,
        url("https://login.example.com/")?,
        user("t4-user")?,
    ))?;
    w.clock.advance(emblem_domain::vault::FIRST_STEP_MS);
    commit(&mut w, tab, "https://auth.example.com/password")?;
    send(&mut w, tab, "https://auth.example.com/password", "", 9)?;
    commit(&mut w, tab, "https://example.com/home")?;
    w.ev(sign_in_checked(tab, HoldId(9), false))?;
    assert_eq!(prompts(&w).map(|p| p.user.as_str()), Some(""));
    Ok(())
}

#[test]
fn a_form_gone_in_place_is_checked_by_the_one_timer() -> Res<()> {
    let mut w = W::on(false)?;
    let tab = w.open(PAGE, false)?;
    w.index(json!([]))?;
    send(&mut w, tab, PAGE, "t4-user", 7)?;
    let from = w.mark();
    w.ev(sign_in_forms_gone(tab))?;
    let timers: Vec<(u64, ReplyId)> = w
        .since(from)
        .iter()
        .filter_map(|e| match e {
            Effect::Timer { after_ms, reply } => Some((*after_ms, *reply)),
            _ => None,
        })
        .collect();
    assert_eq!(timers.len(), 1);
    assert_eq!(timers[0].0, SETTLE_MS);
    assert_eq!(checks(w.since(from)), 0, "not at once");
    w.clock.advance(SETTLE_MS);
    let from = w.mark();
    w.ev(WebEvent::TimerFired { reply: timers[0].1 })?;
    assert_eq!(
        w.since(from)
            .iter()
            .filter(|e| matches!(e, Effect::VaultCheckSignIn { .. }))
            .collect::<Vec<_>>(),
        [&Effect::VaultCheckSignIn {
            tab,
            hold: HoldId(7)
        }]
    );
    // A timer that is not the vault's changes nothing.
    let from = w.mark();
    w.ev(WebEvent::TimerFired {
        reply: ReplyId(999_999),
    })?;
    assert!(w.since(from).is_empty());
    // A prompt, unanswered, goes after `HOLD_MAX_MS` (its hold is gone by then).
    w.ev(sign_in_checked(tab, HoldId(7), false))?;
    assert!(prompts(&w).is_some());
    w.clock.advance(HOLD_MAX_MS);
    w.internal("vault.expire", json!({}))?;
    assert!(prompts(&w).is_none());
    Ok(())
}

#[test]
fn closing_the_tab_drops_its_holds_and_its_prompt() -> Res<()> {
    let mut w = W::on(false)?;
    let tab = w.open(PAGE, false)?;
    w.open("https://example.org/", false)?;
    w.ui("tab.select", json!({ "id": tab.0 }))?;
    w.index(json!([]))?;
    send(&mut w, tab, PAGE, "t4-user", 7)?;
    commit(&mut w, tab, "https://example.com/home")?;
    w.ev(sign_in_checked(tab, HoldId(7), false))?;
    send(&mut w, tab, "https://example.com/home", "t4-user", 8)?;
    let from = w.mark();
    w.ui("tab.close", json!({ "id": tab.0 }))?;
    let mut dropped = drops(w.since(from));
    dropped.sort();
    assert_eq!(dropped, [HoldId(7), HoldId(8)]);
    assert!(prompts(&w).is_none());
    assert!(w.vault().signin.holds().is_empty());
    Ok(())
}

// ---- R4: the engine's wall ----------------------------------------------------------------------

#[test]
fn a_private_tab_changes_nothing_and_asks_for_nothing() -> Res<()> {
    let mut w = W::on(false)?;
    w.index(one_saved(1, SITE, "t4-user"))?;
    let tab = w.open(PAGE, true)?;
    let events = [
        sign_in_field(tab, url(PAGE)?, FieldKind::Password, true),
        sign_in_field_left(tab),
        sign_in_sent(tab, url(PAGE)?, user("t4-user")?, HoldId(7)),
        sign_in_name(tab, url(PAGE)?, user("t4-user")?),
        sign_in_forms_gone(tab),
        sign_in_checked(tab, HoldId(7), false),
    ];
    for e in events {
        let before = w.vault().clone();
        let from = w.mark();
        let records = w.host.persisted.len();
        let name = format!("{e:?}");
        w.ev(e)?;
        assert_eq!(w.vault(), &before, "{name}");
        assert!(w.since(from).is_empty(), "{name}: {:?}", w.since(from));
        assert_eq!(w.host.persisted.len(), records, "{name}");
    }
    // A commit and a close of the private tab: no vault effect either.
    let from = w.mark();
    commit(&mut w, tab, "https://example.com/home")?;
    w.ui("tab.close", json!({ "id": tab.0 }))?;
    assert!(drops(w.since(from)).is_empty());
    assert!(checks(w.since(from)) == 0);
    Ok(())
}

#[test]
fn answer_prompt_refuses_a_private_tab_before_it_writes() -> Res<()> {
    let mut w = W::on(false)?;
    let tab = w.open(PAGE, true)?;
    // The other two walls are down here: a prompt for the private tab is put in the state.
    let prompt = SavePrompt {
        tab,
        site: site(SITE)?,
        user: user("t4-user")?,
        hold: HoldId(7),
        update_of: None,
        shown_at: Millis(1),
    };
    w.engine.install_state(
        |mut st| {
            st.vault.prompt = Some(prompt);
            st
        },
        &mut w.web,
        &mut w.host,
    );
    for answer in ["save", "notNow", "never"] {
        let from = w.mark();
        let records = w.host.persisted.len();
        let got = w.press("vault.answerPrompt", json!({ "answer": answer }));
        assert_eq!(
            got.err().map(|e| e.code),
            Some(ErrorCode::Unavailable),
            "{answer}"
        );
        assert!(w.since(from).is_empty(), "{answer}");
        assert_eq!(w.host.persisted.len(), records, "{answer}");
        assert!(w.vault().never.is_empty(), "{answer}");
    }
    let got = w.press("vault.fill", json!({ "tab": tab.0, "login": 1 }));
    assert_eq!(got.err().map(|e| e.code), Some(ErrorCode::Unavailable));
    let got = w.ui("vault.closeOffer", json!({ "tab": tab.0 }));
    assert_eq!(got.err().map(|e| e.code), Some(ErrorCode::Unavailable));
    Ok(())
}

// ---- R3: a gesture for every change -----------------------------------------------------------

/// Every vault command that changes something or shows a secret needs a gesture: adding a command
/// with `Access::Gesture` makes this table wrong until it gets a row.
const GESTURE: [(&str, &str); 10] = [
    ("vault.fill", r#"{"login":1}"#),
    ("vault.answerPrompt", r#"{"answer":"save"}"#),
    ("vault.removeNever", r#"{"site":"https://example.com"}"#),
    ("vault.reveal", r#"{"login":1}"#),
    ("vault.copyPassword", r#"{"login":1}"#),
    ("vault.copyUsername", r#"{"login":1}"#),
    (
        "vault.add",
        r#"{"site":"https://example.com","user":"t4-user","pad":1}"#,
    ),
    ("vault.edit", r#"{"login":1,"user":"t4-user"}"#),
    ("vault.delete", r#"{"logins":[1]}"#),
    ("vault.import", r#"{"source":"csv"}"#),
];

#[test]
fn every_change_needs_a_gesture() -> Res<()> {
    let registry = Registry::build(cmds::all())?;
    let mut gesture: Vec<&str> = registry
        .iter()
        .filter(|s| s.id().starts_with("vault.") && s.access() == Access::Gesture)
        .map(|s| s.id())
        .collect();
    gesture.sort_unstable();
    let mut table: Vec<&str> = GESTURE.iter().map(|(id, _)| *id).collect();
    table.sort_unstable();
    assert_eq!(gesture, table);
    let (mut w, _) = offered()?;
    w.clock.advance(CLICK_GUARD_MS);
    for (id, params) in GESTURE {
        let from = w.mark();
        let got = w.ui(id, serde_json::from_str(params)?);
        assert_eq!(
            got.err().map(|e| e.code),
            Some(ErrorCode::GestureRequired),
            "{id}"
        );
        assert!(w.since(from).is_empty(), "{id}");
    }
    Ok(())
}

// ---- the flag ----------------------------------------------------------------------------------

/// The window's twelve vault commands.
const UI_COMMANDS: [(&str, &str); 12] = [
    ("vault.fill", r#"{"login":1}"#),
    ("vault.closeOffer", r#"{}"#),
    ("vault.answerPrompt", r#"{"answer":"save"}"#),
    ("vault.removeNever", r#"{"site":"https://example.com"}"#),
    ("vault.load", r#"{}"#),
    ("vault.reveal", r#"{"login":1}"#),
    ("vault.copyPassword", r#"{"login":1}"#),
    ("vault.copyUsername", r#"{"login":1}"#),
    (
        "vault.add",
        r#"{"site":"https://example.com","user":"t4-user","pad":1}"#,
    ),
    ("vault.edit", r#"{"login":1,"user":"t4-user"}"#),
    ("vault.delete", r#"{"logins":[1]}"#),
    ("vault.import", r#"{"source":"csv"}"#),
];

#[test]
fn with_the_flag_off_every_command_is_unavailable_and_does_nothing() -> Res<()> {
    let mut w = W::off()?;
    let tab = w.open(PAGE, false)?;
    for (id, params) in UI_COMMANDS {
        let from = w.mark();
        let got = w.press(id, serde_json::from_str(params)?);
        assert_eq!(
            got.err().map(|e| e.code),
            Some(ErrorCode::Unavailable),
            "{id}"
        );
        assert!(w.since(from).is_empty(), "{id}");
    }
    for (id, params) in [
        ("vault.indexLoaded", json!({ "entries": [] })),
        ("vault.compared", json!({ "hold": 1, "same": true })),
        (
            "vault.imported",
            json!({ "report": { "format": null, "added": 0, "skipped": {}, "failed": 0, "plaintextFile": false } }),
        ),
        ("vault.expire", json!({})),
    ] {
        let got = w.internal(id, params);
        assert_eq!(
            got.err().map(|e| e.code),
            Some(ErrorCode::Unavailable),
            "{id}"
        );
    }
    // The page's reports change nothing either.
    let from = w.mark();
    w.ev(sign_in_field(tab, url(PAGE)?, FieldKind::Password, true))?;
    w.ev(sign_in_sent(tab, url(PAGE)?, user("t4-user")?, HoldId(7)))?;
    assert!(w.since(from).is_empty());
    assert_eq!(w.vault(), &VaultState::default());
    Ok(())
}

#[test]
fn the_flag_tells_the_web_engine_and_off_drops_everything() -> Res<()> {
    let mut w = W::off()?;
    let from = w.mark();
    w.ui(
        "settings.set",
        json!({ "key": "flags.passwords", "value": true }),
    )?;
    assert_eq!(w.since(from), [Effect::SetFormsEnabled { on: true }]);
    let tab = w.open(PAGE, false)?;
    w.index(one_saved(1, SITE, "t4-user"))?;
    w.ev(sign_in_field(tab, url(PAGE)?, FieldKind::Password, true))?;
    send(&mut w, tab, PAGE, "t4-new", 7)?;
    let from = w.mark();
    w.ui(
        "settings.set",
        json!({ "key": "flags.passwords", "value": false }),
    )?;
    assert_eq!(drops(w.since(from)), [HoldId(7)]);
    assert!(
        w.since(from)
            .contains(&Effect::SetFormsEnabled { on: false })
    );
    assert!(w.vault().index.is_none());
    assert!(w.vault().offer.is_none());
    assert!(w.vault().signin.holds().is_empty());
    Ok(())
}

// ---- the Passwords page's commands ------------------------------------------------------------

#[test]
fn the_page_commands_check_the_index_and_ask_the_app() -> Res<()> {
    let mut w = W::on(false)?;
    let got = w.press("vault.reveal", json!({ "login": 1 }));
    assert_eq!(
        got.err().map(|e| e.code),
        Some(ErrorCode::NotFound),
        "no index yet"
    );
    let from = w.mark();
    w.ui("vault.load", json!({}))?;
    assert_eq!(w.since(from), [Effect::VaultLoadIndex]);
    w.index(one_saved(1, SITE, "t4-user"))?;
    let from = w.mark();
    w.press("vault.reveal", json!({ "login": 1 }))?;
    w.press("vault.copyPassword", json!({ "login": 1 }))?;
    w.press("vault.copyUsername", json!({ "login": 1 }))?;
    w.press("vault.delete", json!({ "logins": [1, 1] }))?;
    w.press("vault.import", json!({ "source": "search" }))?;
    w.press(
        "vault.add",
        json!({ "site": "example.org", "user": "t4-user", "pad": 3 }),
    )?;
    w.press(
        "vault.edit",
        json!({ "login": 1, "site": "https://example.net", "pad": 4 }),
    )?;
    let got = w.since(from).to_vec();
    assert!(matches!(&got[0], Effect::VaultReveal { login: LoginId(1) }));
    assert!(matches!(
        &got[1],
        Effect::VaultCopyPassword {
            login: LoginId(1),
            clear_after_ms: 90_000
        }
    ));
    assert!(matches!(&got[2], Effect::CopyText { text } if text.as_str() == "t4-user"));
    assert_eq!(
        got[3],
        Effect::VaultDelete {
            logins: vec![LoginId(1)]
        }
    );
    assert!(matches!(&got[4], Effect::VaultImport { .. }));
    assert_eq!(
        got[5],
        Effect::VaultSave {
            secret: SecretRef::Pad(PadId(3)),
            site: site("https://example.org")?,
            user: user("t4-user")?,
            replace: None,
        }
    );
    assert_eq!(
        got[6],
        Effect::VaultEdit {
            login: LoginId(1),
            site: site("https://example.net")?,
            user: user("t4-user")?,
            secret: Some(SecretRef::Pad(PadId(4))),
        }
    );
    for (id, params, code) in [
        (
            "vault.add",
            json!({ "site": "javascript:alert(1)", "user": "a", "pad": 1 }),
            ErrorCode::BadParams,
        ),
        (
            "vault.add",
            json!({ "site": SITE, "user": "bad\u{7}name", "pad": 1 }),
            ErrorCode::BadParams,
        ),
        (
            "vault.add",
            json!({ "site": SITE, "user": "t4-user", "pad": 1 }),
            ErrorCode::BadParams,
        ),
        (
            "vault.edit",
            json!({ "login": 2, "user": "x" }),
            ErrorCode::NotFound,
        ),
        (
            "vault.delete",
            json!({ "logins": [1, 2] }),
            ErrorCode::NotFound,
        ),
        (
            "vault.delete",
            json!({ "logins": [] }),
            ErrorCode::BadParams,
        ),
        (
            "vault.removeNever",
            json!({ "site": SITE }),
            ErrorCode::NotFound,
        ),
    ] {
        let got = w.press(id, params);
        assert_eq!(
            got.as_ref().err().map(|e| e.code),
            Some(code),
            "{id}: {got:?}"
        );
    }
    let report = json!({ "format": "chromium", "added": 3, "skipped": { "alreadySaved": 1 }, "failed": 0, "plaintextFile": true });
    w.internal("vault.imported", json!({ "report": report }))?;
    assert_eq!(w.vault().last_import.as_ref().map(|r| r.added), Some(3));
    Ok(())
}

// ---- the probe --------------------------------------------------------------------------------

#[test]
fn the_probe_shows_vault_facts_in_a_test_world_only() -> Res<()> {
    let mut w = W::on(true)?;
    let tab = w.open(PAGE, false)?;
    w.index(one_saved(1, SITE, USER_MARK))?;
    w.ev(sign_in_field(tab, url(PAGE)?, FieldKind::Password, true))?;
    let probe = w.probe()?;
    assert_eq!(probe["vault"]["offerOpen"], json!(true));
    assert_eq!(probe["vault"]["offerRows"], json!(1));
    assert_eq!(probe["vault"]["offerRect"]["y"], json!(100.0));
    assert_eq!(probe["vault"]["promptOpen"], json!(false));
    assert!(!probe.to_string().contains(USER_MARK));
    assert!(!probe["vault"].to_string().contains("example.com"));

    let (mut real, _) = offered()?;
    let probe = real.probe()?;
    assert!(probe.get("vault").is_none(), "{probe}");
    Ok(())
}

// ---- the leak test ------------------------------------------------------------------------------

#[test]
fn no_password_and_no_stray_username_anywhere() -> Res<()> {
    let mut w = W::on(true)?;
    let tab = w.open(PAGE, false)?;
    w.index(one_saved(1, SITE, USER_MARK))?;
    let mut seen: Vec<String> = Vec::new();
    fn step(w: &mut W, e: WebEvent, seen: &mut Vec<String>) -> Res<()> {
        seen.push(format!("{e:?}"));
        w.ev(e)
    }
    step(
        &mut w,
        sign_in_field(tab, url(PAGE)?, FieldKind::Password, true),
        &mut seen,
    )?;
    seen.push(w.probe()?.to_string());
    w.clock.advance(CLICK_GUARD_MS);
    w.press("vault.fill", json!({ "login": 1 }))?;
    // The hold stands for `PASS_MARK` in the web engine; the engine only ever sees its id.
    step(
        &mut w,
        sign_in_name(tab, url(PAGE)?, user(USER_MARK)?),
        &mut seen,
    )?;
    step(
        &mut w,
        sign_in_sent(tab, url(PAGE)?, user(USER_MARK)?, HoldId(7)),
        &mut seen,
    )?;
    step(&mut w, sign_in_forms_gone(tab), &mut seen)?;
    commit(&mut w, tab, "https://example.com/home")?;
    step(&mut w, sign_in_checked(tab, HoldId(7), false), &mut seen)?;
    w.internal("vault.compared", json!({ "hold": 7, "same": false }))?;
    seen.push(w.probe()?.to_string());
    w.press("vault.answerPrompt", json!({ "answer": "save" }))?;
    w.press("vault.copyPassword", json!({ "login": 1 }))?;
    w.press("vault.reveal", json!({ "login": 1 }))?;
    w.press("vault.edit", json!({ "login": 1, "pad": 2 }))?;
    let _ = w.press(
        "vault.add",
        json!({ "site": SITE, "user": USER_MARK, "pad": 3 }),
    );
    let _ = w.press("vault.edit", json!({ "login": 1, "user": "bad\u{7}name" }));
    w.ui(
        "settings.set",
        json!({ "key": "flags.passwords", "value": false }),
    )?;
    seen.push(w.probe()?.to_string());

    // The username is in `VaultSave` and `VaultEdit` (and the state), never in a `Debug`.
    assert!(
        w.web
            .applied
            .iter()
            .any(|e| matches!(e, Effect::VaultSave { user, .. } if user.as_str() == USER_MARK))
    );
    for e in &w.web.applied {
        let debug = format!("{e:?}");
        assert!(!debug.contains(PASS_MARK), "{debug}");
        assert!(!debug.contains(USER_MARK), "an effect's Debug: {debug}");
    }
    let state_debug = format!("{:?}", w.state().vault);
    let events_debug = format!(
        "{:?}",
        [
            Event::VaultPromptShown {
                prompt: SavePrompt {
                    tab,
                    site: site(SITE)?,
                    user: user(USER_MARK)?,
                    hold: HoldId(7),
                    update_of: None,
                    shown_at: Millis(0),
                },
            },
            Event::VaultSignIn {
                tracker: w.state().vault.signin.clone(),
            },
        ]
    );
    for text in seen
        .iter()
        .chain(&w.answers)
        .chain([&state_debug, &events_debug])
    {
        assert!(!text.contains(PASS_MARK), "{text}");
        assert!(!text.contains(USER_MARK), "{text}");
    }
    for r in &w.host.persisted {
        let debug = format!("{r:?}");
        assert!(
            !debug.contains(USER_MARK) && !debug.contains(PASS_MARK),
            "{debug}"
        );
    }
    Ok(())
}

// ---- P4 F-page: the review's findings (`review-p4-page.md`) -------------------------------------

/// H1: during a navigation the page that is leaving still posts, and the web engine used to name
/// it by the address it is going to. A `SignInSent` or a `SignInName` whose page is not on the
/// tab's site holds nothing, prompts nothing and plants no first-step name.
#[test]
fn a_page_that_is_leaving_holds_nothing_for_the_site_it_goes_to() -> Res<()> {
    let mut w = W::on(false)?;
    let tab = w.open("https://evil.example/", false)?;
    w.index(json!([]))?;
    // evil.example sends itself to bank.example; before the commit it posts as bank.example.
    let from = w.mark();
    send(&mut w, tab, "https://bank.example/", "victim@mail", 7)?;
    assert_eq!(drops(w.since(from)), [HoldId(7)], "its hold is dropped");
    assert!(w.vault().signin.holds().is_empty(), "nothing in flight");
    w.ev(sign_in_name(
        tab,
        url("https://bank.example/")?,
        user("victim@mail")?,
    ))?;
    commit(&mut w, tab, "https://bank.example/")?;
    w.ev(sign_in_checked(tab, HoldId(7), false))?;
    assert!(prompts(&w).is_none(), "no prompt for the bank");
    // The bank's own password-only step: the planted name is not its username.
    send(&mut w, tab, "https://bank.example/", "", 8)?;
    commit(&mut w, tab, "https://bank.example/home")?;
    w.ev(sign_in_checked(tab, HoldId(8), false))?;
    assert_eq!(prompts(&w).map(|p| p.user.as_str()), Some(""));
    Ok(())
}

/// H1, the other way round: the person typed the bank's address (the tab is on it already) and the
/// old page, still alive, posts as itself.
#[test]
fn the_old_page_of_a_typed_address_holds_nothing() -> Res<()> {
    let mut w = W::on(false)?;
    let tab = w.open("https://evil.example/", false)?;
    w.index(json!([]))?;
    w.ui("tab.navigate", json!({ "url": "https://bank.example/" }))?;
    let from = w.mark();
    send(&mut w, tab, "https://evil.example/", "victim@mail", 7)?;
    assert_eq!(drops(w.since(from)), [HoldId(7)]);
    assert!(w.vault().signin.holds().is_empty());
    Ok(())
}

/// M4: `field_site`'s two checks, each on its own.
#[test]
fn an_offer_needs_the_selected_tab_and_the_tabs_own_site() -> Res<()> {
    let mut w = W::on(false)?;
    let tab = w.open(PAGE, false)?;
    // Another site than the tab's: no offer, and the index is not even asked for.
    let from = w.mark();
    w.ev(sign_in_field(
        tab,
        url("https://bank.example/login")?,
        FieldKind::Password,
        true,
    ))?;
    assert!(w.since(from).is_empty(), "{:?}", w.since(from));
    assert!(w.vault().pending_field.is_none());
    w.index(json!([
        { "id": 1, "site": SITE, "user": "t4-user", "lastUsedS": null },
        { "id": 2, "site": "https://bank.example", "user": "t4-user", "lastUsedS": null }
    ]))?;
    w.ev(sign_in_field(
        tab,
        url("https://bank.example/login")?,
        FieldKind::Password,
        true,
    ))?;
    assert!(
        w.vault().offer.is_none(),
        "the bank's accounts on example.com"
    );
    // A tab that is not selected: no offer, though its page is its own site.
    let other = w.open("https://example.org/", false)?;
    assert_ne!(other, tab);
    let from = w.mark();
    w.ev(sign_in_field(tab, url(PAGE)?, FieldKind::Password, true))?;
    assert!(w.vault().offer.is_none(), "a background tab");
    assert!(w.since(from).is_empty());
    // Control: selected, on its own site.
    w.ui("tab.select", json!({ "id": tab.0 }))?;
    w.ev(sign_in_field(tab, url(PAGE)?, FieldKind::Password, true))?;
    assert_eq!(
        w.vault().offer.as_ref().map(|o| o.offers.exact.clone()),
        Some(vec![LoginId(1)])
    );
    Ok(())
}

/// M1: the check at the commit runs before the new page's forms script exists (it answers "a box
/// is there"); the page is asked again when it has loaded.
#[test]
fn a_sign_in_that_loads_a_new_page_is_checked_again_when_it_has_loaded() -> Res<()> {
    let mut w = W::on(false)?;
    let tab = w.open(PAGE, false)?;
    w.index(json!([]))?;
    send(&mut w, tab, PAGE, "t4-user", 7)?;
    // A load that ends with no commit (an XHR sign-in, a 204) is not a reason to ask.
    let from = w.mark();
    w.ev(WebEvent::LoadFinished { tab })?;
    assert_eq!(checks(w.since(from)), 0);
    let from = w.mark();
    commit(&mut w, tab, "https://example.com/home")?;
    assert_eq!(checks(w.since(from)), 1, "asked at the commit");
    // What web-wk answers while the new document has no forms script yet.
    w.ev(sign_in_checked(tab, HoldId(7), true))?;
    assert!(prompts(&w).is_none());
    let from = w.mark();
    w.ev(WebEvent::LoadFinished { tab })?;
    assert_eq!(
        w.since(from)
            .iter()
            .filter(|e| matches!(e, Effect::VaultCheckSignIn { .. }))
            .collect::<Vec<_>>(),
        [&Effect::VaultCheckSignIn {
            tab,
            hold: HoldId(7)
        }],
        "asked again when the page has loaded"
    );
    w.ev(sign_in_checked(tab, HoldId(7), false))?;
    assert!(prompts(&w).is_some(), "and it worked");
    Ok(())
}

/// P4 defects fix, defect 1 (the close-out's reproduction): a wrong password on 127.0.0.1:18471
/// (the server answers the form again), then the same tab goes to a page with no password box on
/// another site within 45 s. The page the send loaded still had a box when it had loaded: refused,
/// dropped at once, and the later page prompts nothing ("Update password?" for the wrong one).
#[test]
fn a_refused_sign_in_never_prompts_after_the_tab_moves_on() -> Res<()> {
    let wrong = "http://127.0.0.1:18471/wrong";
    let mut w = W::on(false)?;
    let tab = w.open(wrong, false)?;
    w.index(one_saved(4, "http://127.0.0.1:18471", "t4-user"))?;
    send(&mut w, tab, wrong, "t4-user", 7)?;
    commit(&mut w, tab, wrong)?;
    w.ev(sign_in_checked(tab, HoldId(7), true))?;
    assert!(
        w.vault().signin.holds_hold(HoldId(7)),
        "the commit decides nothing"
    );
    w.ev(WebEvent::LoadFinished { tab })?;
    let from = w.mark();
    w.ev(sign_in_checked(tab, HoldId(7), true))?;
    assert_eq!(
        drops(w.since(from)),
        [HoldId(7)],
        "refused: dropped at once"
    );
    assert!(w.vault().signin.holds().is_empty());
    assert!(prompts(&w).is_none());
    w.clock.advance(5_000);
    let from = w.mark();
    commit(&mut w, tab, "http://127.0.0.1:18472/frame")?;
    w.ev(WebEvent::LoadFinished { tab })?;
    w.ev(sign_in_checked(tab, HoldId(7), false))?;
    assert_eq!(checks(w.since(from)), 0);
    assert!(prompts(&w).is_none(), "no prompt for the wrong password");
    assert!(
        !w.since(from)
            .iter()
            .any(|e| matches!(e, Effect::VaultCompare { .. }))
    );
    Ok(())
}

/// Defect 1, rule (b): once the page the send loaded has been asked at its load, a later
/// navigation never settles the sign-in: it drops it.
#[test]
fn a_navigation_after_the_settle_check_drops_the_sign_in() -> Res<()> {
    let mut w = W::on(false)?;
    let tab = w.open(PAGE, false)?;
    w.index(json!([]))?;
    send(&mut w, tab, PAGE, "t4-user", 7)?;
    commit(&mut w, tab, PAGE)?;
    w.ev(sign_in_checked(tab, HoldId(7), true))?;
    w.ev(WebEvent::LoadFinished { tab })?;
    // The settle check's answer has not come back; the tab moves on.
    let from = w.mark();
    commit(&mut w, tab, "https://other.example.org/")?;
    assert_eq!(drops(w.since(from)), [HoldId(7)]);
    assert_eq!(checks(w.since(from)), 0);
    w.ev(WebEvent::LoadFinished { tab })?;
    w.ev(sign_in_checked(tab, HoldId(7), false))?;
    assert!(prompts(&w).is_none());
    Ok(())
}

/// #15, a page that checks the password by script and leaves its box there: the person moving on
/// from it drops the wrong password, and the page they go to prompts nothing.
#[test]
fn moving_on_from_a_page_that_refused_in_place_drops_the_sign_in() -> Res<()> {
    let mut w = W::on(false)?;
    let tab = w.open(PAGE, false)?;
    w.index(json!([]))?;
    send(&mut w, tab, PAGE, "t4-user", 7)?;
    let from = w.mark();
    w.ev(sign_in_refused(tab))?;
    assert_eq!(drops(w.since(from)), [HoldId(7)]);
    assert!(w.vault().signin.holds().is_empty());
    let from = w.mark();
    commit(&mut w, tab, "https://example.com/reset")?;
    w.ev(WebEvent::LoadFinished { tab })?;
    w.ev(sign_in_checked(tab, HoldId(7), false))?;
    assert_eq!(checks(w.since(from)), 0);
    assert!(prompts(&w).is_none());
    Ok(())
}

/// #15: an address, back and forward ask the page being left, before the web engine is told to go,
/// and "a box" there is a refusal. A reload asks nothing: the page it loads decides.
#[test]
fn leaving_by_the_browser_asks_the_page_that_sent_the_sign_in() -> Res<()> {
    let there = json!({ "url": "https://example.org/" });
    for (id, params) in [
        ("tab.navigate", there),
        ("tab.back", json!({})),
        ("tab.forward", json!({})),
    ] {
        let mut w = W::on(false)?;
        let tab = w.open(PAGE, false)?;
        w.index(json!([]))?;
        send(&mut w, tab, PAGE, "t4-user", 7)?;
        let from = w.mark();
        w.ui(id, params.clone())?;
        let asked = w
            .since(from)
            .iter()
            .position(|e| matches!(e, Effect::VaultCheckSignIn { .. }));
        let went = w.since(from).iter().position(|e| {
            matches!(
                e,
                Effect::Navigate { .. } | Effect::Back { .. } | Effect::Forward { .. }
            )
        });
        assert!(asked.is_some() && asked < went, "{id}: {asked:?} {went:?}");
        let from = w.mark();
        w.ev(sign_in_checked(tab, HoldId(7), true))?;
        assert_eq!(drops(w.since(from)), [HoldId(7)], "{id}");
        commit(&mut w, tab, "https://example.org/")?;
        w.ev(WebEvent::LoadFinished { tab })?;
        assert!(prompts(&w).is_none(), "{id}");

        // The box had gone: it worked, and it is asked for the site it was sent to.
        let mut w = W::on(false)?;
        let tab = w.open(PAGE, false)?;
        w.index(json!([]))?;
        send(&mut w, tab, PAGE, "t4-user", 7)?;
        w.ui(id, params)?;
        w.ev(sign_in_checked(tab, HoldId(7), false))?;
        assert_eq!(prompts(&w).map(|p| p.site.clone()), Some(site(SITE)?));
    }
    let mut w = W::on(false)?;
    let tab = w.open(PAGE, false)?;
    send(&mut w, tab, PAGE, "t4-user", 7)?;
    let from = w.mark();
    w.ui("tab.reload", json!({}))?;
    assert_eq!(checks(w.since(from)), 0, "a reload");
    assert!(w.vault().signin.holds_hold(HoldId(7)));
    Ok(())
}

/// Defect 1 keeps SSO with M1: the first page is on another site, "a box" at its commit, none at
/// its load: a prompt for the send-time site.
#[test]
fn an_sso_redirect_checked_at_its_load_saves_for_the_send_time_site() -> Res<()> {
    let mut w = W::on(false)?;
    let tab = w.open("https://accounts.example.com/signin", false)?;
    w.index(json!([]))?;
    send(
        &mut w,
        tab,
        "https://accounts.example.com/signin",
        "t4-user",
        7,
    )?;
    commit(&mut w, tab, "https://sso.example.org/landing")?;
    w.ev(sign_in_checked(tab, HoldId(7), true))?;
    w.ev(WebEvent::LoadFinished { tab })?;
    w.ev(sign_in_checked(tab, HoldId(7), false))?;
    assert_eq!(
        prompts(&w).map(|p| p.site.text()).as_deref(),
        Some("https://accounts.example.com")
    );
    Ok(())
}

/// Defect 2: the command takes a gesture for every answer, Not now too (the bar sends each with
/// one); without it, the prompt stays.
#[test]
fn not_now_needs_the_gesture_too() -> Res<()> {
    let mut w = W::on(false)?;
    let tab = w.open(PAGE, false)?;
    w.index(json!([]))?;
    send(&mut w, tab, PAGE, "t4-user", 7)?;
    commit(&mut w, tab, "https://example.com/home")?;
    w.ev(sign_in_checked(tab, HoldId(7), false))?;
    let got = w.ui("vault.answerPrompt", json!({ "answer": "notNow" }));
    assert_eq!(got.err().map(|e| e.code), Some(ErrorCode::GestureRequired));
    assert!(prompts(&w).is_some());
    w.press("vault.answerPrompt", json!({ "answer": "notNow" }))?;
    assert!(prompts(&w).is_none());
    Ok(())
}

/// M2: an offer's ids are a snapshot. `vault.fill` asks the index as it is now whether the login
/// is still offered for the offer's site.
#[test]
fn fill_refuses_a_login_that_now_names_another_sites_sign_in() -> Res<()> {
    let (mut w, tab) = offered()?;
    w.clock.advance(CLICK_GUARD_MS);
    // The index changed under the open offer: id 1 is now the bank's.
    let bank = serde_json::from_value(json!([
        { "id": 1, "site": "https://bank.example", "user": "me", "lastUsedS": null }
    ]))?;
    w.engine.install_state(
        |mut st| {
            st.vault.index = Some(bank);
            st
        },
        &mut w.web,
        &mut w.host,
    );
    assert!(w.vault().offer.is_some(), "the offer is still up");
    let from = w.mark();
    let got = w.press("vault.fill", json!({ "tab": tab.0, "login": 1 }));
    assert_eq!(got.err().map(|e| e.code), Some(ErrorCode::BadParams));
    assert!(
        !w.since(from)
            .iter()
            .any(|e| matches!(e, Effect::VaultFill { .. }))
    );
    Ok(())
}

/// M2: a reloaded index refreshes the open offer (or closes it): an id that is another site's now
/// is no longer listed, and an offer that changed re-arms its click guard.
#[test]
fn a_reloaded_index_refreshes_the_open_offer() -> Res<()> {
    let mut w = W::on(false)?;
    let tab = w.open(PAGE, false)?;
    w.index(json!([
        { "id": 1, "site": SITE, "user": "t4-user", "lastUsedS": null },
        { "id": 2, "site": SITE, "user": "t4-other", "lastUsedS": null }
    ]))?;
    w.ev(sign_in_field(tab, url(PAGE)?, FieldKind::Password, true))?;
    let shown = w
        .vault()
        .offer
        .as_ref()
        .map(|o| o.shown_at)
        .ok_or("an offer")?;
    w.clock.advance(CLICK_GUARD_MS);
    // The same index again: the offer stays as it was.
    w.index(json!([
        { "id": 1, "site": SITE, "user": "t4-user", "lastUsedS": null },
        { "id": 2, "site": SITE, "user": "t4-other", "lastUsedS": null }
    ]))?;
    assert_eq!(w.vault().offer.as_ref().map(|o| o.shown_at), Some(shown));
    // Id 1 is the bank's now.
    w.index(json!([
        { "id": 1, "site": "https://bank.example", "user": "me", "lastUsedS": null },
        { "id": 2, "site": SITE, "user": "t4-other", "lastUsedS": null }
    ]))?;
    let offer = w.vault().offer.clone().ok_or("still an offer")?;
    assert_eq!(offer.offers.exact, [LoginId(2)]);
    assert!(offer.shown_at > shown, "a changed offer re-arms the guard");
    let got = w.press("vault.fill", json!({ "login": 2 }));
    assert_eq!(got.err().map(|e| e.code), Some(ErrorCode::Unavailable));
    // Nothing of this site any more: the offer goes.
    w.index(one_saved(1, "https://bank.example", "me"))?;
    assert!(w.vault().offer.is_none());
    Ok(())
}

/// L1: a prompt belongs to its tab. A sign-in in a background tab never replaces the selected
/// tab's prompt or drops its hold.
#[test]
fn a_background_tab_never_replaces_the_selected_tabs_prompt() -> Res<()> {
    let mut w = W::on(false)?;
    let a = w.open(PAGE, false)?;
    let b = w.open("https://other.example/login", false)?;
    w.ui("tab.select", json!({ "id": a.0 }))?;
    w.index(json!([]))?;
    send(&mut w, a, PAGE, "t4-user", 7)?;
    commit(&mut w, a, "https://example.com/home")?;
    w.ev(sign_in_checked(a, HoldId(7), false))?;
    assert_eq!(prompts(&w).map(|p| p.hold), Some(HoldId(7)));
    // Tab B, in the background, fakes a sign-in that "worked".
    let from = w.mark();
    send(&mut w, b, "https://other.example/login", "t4-user", 8)?;
    commit(&mut w, b, "https://other.example/home")?;
    w.ev(sign_in_checked(b, HoldId(8), false))?;
    assert_eq!(
        prompts(&w).map(|p| p.hold),
        Some(HoldId(7)),
        "A's prompt stays"
    );
    let dropped = drops(w.since(from));
    assert!(!dropped.contains(&HoldId(7)), "A's hold stays: {dropped:?}");
    assert!(dropped.contains(&HoldId(8)), "B's goes: {dropped:?}");
    // A's own next sign-in replaces A's prompt, as before.
    send(&mut w, a, "https://example.com/home", "t4-user", 9)?;
    commit(&mut w, a, "https://example.com/next")?;
    w.ev(sign_in_checked(a, HoldId(9), false))?;
    assert_eq!(prompts(&w).map(|p| p.hold), Some(HoldId(9)));
    Ok(())
}

/// L5: `vault.fill`'s own private-tab wall, with an offer and an index that would let it fill.
#[test]
fn fill_refuses_a_private_tab_that_has_an_offer() -> Res<()> {
    let mut w = W::on(false)?;
    let tab = w.open(PAGE, true)?;
    let index = serde_json::from_value(one_saved(1, SITE, "t4-user"))?;
    let offer = emblem_domain::vault::OfferShown {
        tab,
        site: site(SITE)?,
        kind: FieldKind::Password,
        rect: PageRect {
            x: 0.0,
            y: 0.0,
            w: 10.0,
            h: 10.0,
        },
        offers: emblem_domain::vault::Offers {
            exact: vec![LoginId(1)],
            siblings: vec![],
        },
        shown_at: Millis(1),
    };
    w.engine.install_state(
        |mut st| {
            st.vault.index = Some(index);
            st.vault.offer = Some(offer);
            st
        },
        &mut w.web,
        &mut w.host,
    );
    w.clock.advance(CLICK_GUARD_MS);
    let from = w.mark();
    let got = w.press("vault.fill", json!({ "tab": tab.0, "login": 1 }));
    let err = got.err().ok_or("refused")?;
    assert_eq!(err.code, ErrorCode::Unavailable);
    assert!(err.message.contains("private"), "{}", err.message);
    assert!(w.since(from).is_empty());
    Ok(())
}
