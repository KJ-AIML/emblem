//! A blank tab has no web view until its first navigation (P6 F3, review M1; R1: lightness).
//!
//! ⌘T, `tab.new` without an address, `tab.newPrivate`, the blank tab a last close leaves and the one
//! a space with nothing to show gets are `Life::Record` tabs with no address: the new-tab page is
//! drawn by the window, so a web view behind it would be a dead `WKWebView` (and its content
//! process) kept until the idle sleep. The first `tab.navigate`, `field.submit` or reload-with-an-
//! address makes the view, with the address. A pop-up a page opened is no blank tab: it has the view
//! its page made.
//!
//! Every step checks that the state tells the truth about the web views (`views_agree`): the tabs
//! whose life has a view are exactly the ones the web engine holds a live view for, and a view-less
//! blank tab is not an inconsistency.

use std::error::Error;
use std::sync::Arc;

use emblem_domain::{BrowserState, Life, Tab};
use emblem_engine::{Call, Effect, Engine, EngineError, Outcome, Registry, WebEvent, cmds};
use emblem_primitives::{ErrorCode, SiteUrl, StoreKey, SurfaceId, TabId};
use emblem_testkit::{FakeClock, FakeHost, FakeWeb};
use serde_json::{Value, json};

type Res<T> = Result<T, Box<dyn Error>>;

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

    fn with_state(state: BrowserState) -> Res<W> {
        let clock = Arc::new(FakeClock::new(0));
        let engine = Engine::new(Registry::build(cmds::all())?, state, clock.clone());
        Ok(W {
            engine,
            web: FakeWeb::new(),
            host: FakeHost::new(),
            clock,
        })
    }

    fn exec(&mut self, id: &str, params: Value, call: Call) -> Result<Value, EngineError> {
        let out = self
            .engine
            .execute(id, params, call, &mut self.web, &mut self.host);
        self.views_agree()?;
        match out? {
            Outcome::Ready(v) => Ok(v),
            Outcome::Pending(r) => Err(EngineError::new(
                ErrorCode::Internal,
                format!("unexpected Pending({})", r.0),
            )),
        }
    }

    fn ui(&mut self, id: &str, params: Value) -> Result<Value, EngineError> {
        self.exec(id, params, Call::ui())
    }

    fn script(&mut self, id: &str, params: Value) -> Result<Value, EngineError> {
        self.exec(id, params, Call::script())
    }

    fn internal(&mut self, id: &str, params: Value) -> Result<Value, EngineError> {
        self.exec(id, params, Call::internal())
    }

    fn web_event(&mut self, e: WebEvent) -> Result<(), EngineError> {
        if let WebEvent::Opened {
            surface: Some(s), ..
        } = &e
        {
            self.web.open_pending(*s);
        }
        let out = self.engine.on_web_event(e, &mut self.web, &mut self.host);
        self.views_agree()?;
        out
    }

    /// The tabs whose life has a view are the tabs the web engine holds a live view for; the
    /// surface says the same; no view was made over a live one; no pending view is left.
    fn views_agree(&self) -> Result<(), EngineError> {
        let mut in_state: Vec<TabId> = self
            .state()
            .strip
            .tabs
            .iter()
            .filter(|t| t.life.has_view())
            .map(|t| t.id)
            .collect();
        in_state.sort();
        let live = self.web.live();
        let wrong_surface = self
            .state()
            .strip
            .tabs
            .iter()
            .any(|t| t.life.has_view() != t.surface.is_some());
        if in_state != live
            || wrong_surface
            || !self.web.overwritten.is_empty()
            || !self.web.pending.is_empty()
        {
            return Err(EngineError::new(
                ErrorCode::Internal,
                format!("views disagree: state {in_state:?}, web engine {live:?}"),
            ));
        }
        Ok(())
    }

    fn state(&self) -> &BrowserState {
        self.engine.snapshot()
    }

    fn tab(&self, id: TabId) -> Res<&Tab> {
        self.state()
            .strip
            .get(id)
            .ok_or_else(|| format!("no tab {}", id.0).into())
    }

    fn open(&mut self, params: Value) -> Res<TabId> {
        let out = self.ui("tab.new", params)?;
        Ok(serde_json::from_value(out["id"].clone())?)
    }

    fn creates(&self) -> Vec<&Effect> {
        self.web
            .applied
            .iter()
            .filter(|e| matches!(e, Effect::CreateView { .. }))
            .collect()
    }

    /// How many effects of any kind that make or destroy a view the web engine got.
    fn view_effects(&self) -> usize {
        self.web
            .applied
            .iter()
            .filter(|e| {
                matches!(
                    e,
                    Effect::CreateView { .. }
                        | Effect::RestoreView { .. }
                        | Effect::AdoptView { .. }
                        | Effect::DestroyView { .. }
                )
            })
            .count()
    }
}

fn url(s: &str) -> Res<SiteUrl> {
    Ok(SiteUrl::parse(s)?)
}

fn id_of(v: &Value) -> Res<TabId> {
    Ok(serde_json::from_value(v["id"].clone())?)
}

/// The answer of a call that failed, as its code.
fn code<T: std::fmt::Debug>(r: Result<T, EngineError>) -> Res<ErrorCode> {
    match r {
        Ok(v) => Err(format!("expected an error, got {v:?}").into()),
        Err(e) => Ok(e.code),
    }
}

#[test]
fn a_new_blank_tab_creates_no_web_view() -> Res<()> {
    let mut w = W::new()?;
    let a = w.open(json!({}))?;
    // Command-T: the tab is there and selected, with no view and no web engine call for a view.
    assert_eq!(w.state().strip.selected, Some(a));
    let tab = w.tab(a)?;
    assert_eq!(tab.life, Life::Record);
    assert_eq!(tab.url, None);
    assert_eq!(tab.surface, None);
    assert!(!tab.loading, "a blank tab is not loading");
    assert!(tab.is_blank());
    assert_eq!(w.view_effects(), 0);
    assert!(w.web.created.is_empty());
    assert!(w.web.live().is_empty());
    // The window still asks for the address field (the keyboard is the person's).
    assert!(w.web.applied.contains(&Effect::FocusField));
    Ok(())
}

#[test]
fn fifty_blank_tabs_create_no_web_view() -> Res<()> {
    let mut w = W::new()?;
    for _ in 0..50 {
        w.open(json!({}))?;
    }
    assert_eq!(w.state().strip.tabs.len(), 50);
    assert_eq!(w.view_effects(), 0);
    assert!(w.web.live().is_empty());
    // Opened behind the selected one, the same.
    for _ in 0..5 {
        w.open(json!({ "background": true }))?;
    }
    assert_eq!(w.view_effects(), 0);
    Ok(())
}

#[test]
fn a_tab_opened_with_an_address_still_gets_its_view_at_once() -> Res<()> {
    let mut w = W::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    assert_eq!(
        w.creates(),
        [&Effect::CreateView {
            tab: a,
            url: Some(url("https://a.example/")?),
            private: false,
            share_store_with: None,
            store: StoreKey::World,
        }]
    );
    assert_eq!(w.tab(a)?.life, Life::Active);
    assert!(w.tab(a)?.loading);
    assert!(!w.tab(a)?.is_blank());
    // Behind the selected one, a Background view.
    let b = w.open(json!({ "url": "https://b.example/", "background": true }))?;
    assert_eq!(w.tab(b)?.life, Life::Background);
    assert_eq!(w.web.created, [a, b]);
    Ok(())
}

#[test]
fn the_first_navigation_of_a_blank_tab_creates_exactly_one_view_with_the_address() -> Res<()> {
    let mut w = W::new()?;
    let a = w.open(json!({}))?;
    w.ui(
        "tab.navigate",
        json!({ "url": "https://a.example/?gclid=x" }),
    )?;
    assert_eq!(
        w.creates(),
        [&Effect::CreateView {
            tab: a,
            url: Some(url("https://a.example/")?),
            private: false,
            share_store_with: None,
            store: StoreKey::World,
        }]
    );
    assert_eq!(w.view_effects(), 1);
    let tab = w.tab(a)?;
    assert_eq!(tab.life, Life::Active);
    assert!(tab.surface.is_some());
    assert!(tab.loading);
    assert!(!tab.is_blank());
    // The next navigation is an ordinary one: the view is there.
    w.ui("tab.navigate", json!({ "url": "https://b.example/" }))?;
    assert_eq!(w.view_effects(), 1);
    assert!(
        w.web
            .applied
            .iter()
            .any(|e| matches!(e, Effect::Navigate { tab, .. } if *tab == a))
    );
    Ok(())
}

#[test]
fn field_submit_in_a_blank_tab_creates_its_view_with_the_address_or_the_search() -> Res<()> {
    let mut w = W::new()?;
    let a = w.open(json!({}))?;
    w.ui("field.submit", json!({ "text": "example.com/x" }))?;
    assert_eq!(w.web.created, [a]);
    assert_eq!(w.state().strip.tabs.len(), 1, "the same tab, not a new one");
    assert_eq!(w.tab(a)?.url, Some(url("https://example.com/x")?));
    // A search, in another blank tab.
    let b = w.open(json!({}))?;
    w.ui("field.submit", json!({ "text": "rust lifetimes" }))?;
    assert_eq!(w.web.created, [a, b]);
    let searched = w.tab(b)?.url.as_ref().map(SiteUrl::as_str).unwrap_or("");
    assert!(searched.contains("rust"), "{searched}");
    Ok(())
}

#[test]
fn a_reload_of_a_blank_tab_makes_no_view() -> Res<()> {
    let mut w = W::new()?;
    w.open(json!({}))?;
    w.ui("tab.reload", json!({}))?;
    assert_eq!(w.view_effects(), 0, "a blank tab has nothing to reload");
    Ok(())
}

#[test]
fn a_script_tab_opened_blank_then_navigated_gets_its_view_and_can_be_waited_on() -> Res<()> {
    let mut w = W::new()?;
    let out = w.script("tab.new", json!({}))?;
    let b = id_of(&out)?;
    // A bench tab is never selected, and a blank one has no view yet.
    assert_eq!(w.state().strip.selected, None);
    assert_eq!(w.tab(b)?.life, Life::Record);
    assert_eq!(w.view_effects(), 0);
    // `tab.wait` on it does not hang: it says so at once.
    let waited = w.script("tab.wait", json!({ "id": b.0, "timeout_ms": 1000 }));
    assert_eq!(code(waited)?, ErrorCode::Unavailable);
    // `page.text` too (a page to read is a view to ask).
    assert_eq!(
        code(w.script("page.text", json!({ "id": b.0 })))?,
        ErrorCode::Unavailable
    );
    // The first navigation gives it the view, a Background one (it is not the selected tab).
    w.script(
        "tab.navigate",
        json!({ "id": b.0, "url": "https://a.example/" }),
    )?;
    assert_eq!(w.web.created, [b]);
    assert_eq!(w.tab(b)?.life, Life::Background);
    assert_eq!(w.tab(b)?.url, Some(url("https://a.example/")?));
    assert!(w.tab(b)?.loading);
    // And now it can be waited on: it is loading, so the wait is pending until `LoadFinished`.
    let reply = w.engine.execute(
        "tab.wait",
        json!({ "id": b.0, "timeout_ms": 1000 }),
        Call::script(),
        &mut w.web,
        &mut w.host,
    );
    assert!(matches!(reply, Ok(Outcome::Pending(_))), "{reply:?}");
    Ok(())
}

#[test]
fn a_private_blank_tab_creates_no_view_and_its_first_page_is_private() -> Res<()> {
    let mut w = W::new()?;
    let out = w.ui("tab.newPrivate", json!({}))?;
    let p = id_of(&out)?;
    assert!(w.tab(p)?.private);
    assert_eq!(w.tab(p)?.life, Life::Record);
    assert_eq!(w.view_effects(), 0);
    let q = w.open(json!({ "private": true }))?;
    assert!(w.tab(q)?.private);
    assert_eq!(w.view_effects(), 0);
    // Its first page: one view, private, on the tab's own (never the world's) store.
    w.ui("tab.navigate", json!({ "url": "https://p.example/" }))?;
    assert_eq!(
        w.creates(),
        [&Effect::CreateView {
            tab: q,
            url: Some(url("https://p.example/")?),
            private: true,
            share_store_with: None,
            store: StoreKey::World,
        }]
    );
    assert_eq!(w.tab(q)?.life, Life::Active);
    assert!(w.tab(q)?.private);
    Ok(())
}

#[test]
fn a_restored_blank_tab_gets_no_view_selected_or_not() -> Res<()> {
    let mut w = W::new()?;
    // The only tab, blank and selected.
    let doc = json!({ "version": 1, "tabs": [{ "title": "", "pinned": false }], "selected": 0 });
    w.internal("session.restore", json!({ "doc": doc }))?;
    assert_eq!(w.view_effects(), 0);
    let only = w.state().strip.selected.ok_or("nothing selected")?;
    assert_eq!(w.tab(only)?.life, Life::Record);
    assert!(w.tab(only)?.is_blank());
    // A session with no tab at all opens one blank tab: no view either.
    let mut empty = W::new()?;
    empty.internal(
        "session.restore",
        json!({ "doc": { "version": 1, "tabs": [], "selected": null } }),
    )?;
    assert_eq!(empty.state().strip.tabs.len(), 1);
    assert_eq!(empty.view_effects(), 0);
    // A blank tab among pages: only the selected page gets a view.
    let mut mixed = W::new()?;
    let doc = json!({ "version": 1, "tabs": [
        { "title": "", "pinned": false },
        { "url": "https://a.example/", "title": "", "pinned": false },
        { "title": "", "pinned": false },
    ], "selected": 1 });
    mixed.internal("session.restore", json!({ "doc": doc }))?;
    assert_eq!(mixed.web.created.len(), 1);
    // Selecting a restored blank tab makes no view: a blank tab has nothing to load.
    let blank = mixed.state().strip.tabs[0].id;
    mixed.ui("tab.select", json!({ "id": blank.0 }))?;
    assert_eq!(mixed.web.created.len(), 1);
    assert_eq!(mixed.state().strip.selected, Some(blank));
    Ok(())
}

#[test]
fn a_blank_tab_goes_to_the_session_as_a_blank_tab() -> Res<()> {
    let mut w = W::new()?;
    w.open(json!({}))?;
    // The session record is written for the tab as for any other: no address, no view needed.
    let doc = w
        .host
        .persisted
        .iter()
        .rev()
        .find_map(|r| match r {
            emblem_store::Record::Session(doc) => Some(doc.clone()),
            _ => None,
        })
        .ok_or("no session written")?;
    assert_eq!(doc.tabs.len(), 1);
    assert_eq!(doc.tabs[0].url, None);
    Ok(())
}

#[test]
fn a_popup_tab_still_gets_its_view_blank_or_not() -> Res<()> {
    let mut w = W::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    // `window.open('')`: the page's own pending view is adopted, with no address.
    w.web_event(WebEvent::Opened {
        opener: a,
        surface: Some(SurfaceId(900)),
        url: None,
        gesture: true,
        background: false,
    })?;
    let pop = w.state().strip.selected.ok_or("nothing selected")?;
    assert_ne!(pop, a);
    let tab = w.tab(pop)?;
    assert_eq!(tab.url, None);
    assert_eq!(tab.opener, Some(a));
    assert_eq!(tab.life, Life::Active);
    assert_eq!(tab.surface, Some(SurfaceId(900)));
    assert!(!tab.is_blank(), "a pop-up has the page that opened it");
    assert_eq!(w.web.adopted, [(pop, SurfaceId(900))]);
    // A pop-up the engine makes the view of (a command-click: no pending view), with its address:
    // a view too, made at the address.
    w.web_event(WebEvent::Opened {
        opener: a,
        surface: None,
        url: Some(url("https://linked.example/")?),
        gesture: true,
        background: true,
    })?;
    let made = w
        .state()
        .strip
        .tabs
        .iter()
        .find(|t| t.opener == Some(a) && t.id != pop)
        .ok_or("no second pop-up")?;
    assert!(made.life.has_view());
    assert!(w.web.created.contains(&made.id));
    assert!(!made.is_blank());
    Ok(())
}

#[test]
fn closing_and_reopening_a_blank_tab_makes_no_view() -> Res<()> {
    let mut w = W::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    let blank = w.open(json!({}))?;
    let before = w.view_effects();
    w.ui("tab.close", json!({ "id": blank.0 }))?;
    assert_eq!(w.state().strip.selected, Some(a));
    assert!(
        !w.web
            .applied
            .iter()
            .any(|e| matches!(e, Effect::DestroyView { tab, .. } if *tab == blank)),
        "there is no view to destroy"
    );
    assert_eq!(w.view_effects(), before);
    // Reopen Closed Tab: the blank tab is back, selected, still without a view.
    let out = w.ui("tab.reopen", json!({}))?;
    let back = id_of(&out)?;
    assert_eq!(w.state().strip.selected, Some(back));
    assert_eq!(w.tab(back)?.life, Life::Record);
    assert_eq!(w.view_effects(), before);
    // The last tab of the window, closed from the window: a blank tab replaces it, without a view.
    let mut last = W::new()?;
    let only = last.open(json!({ "url": "https://only.example/" }))?;
    last.ui("tab.close", json!({ "id": only.0 }))?;
    assert_eq!(last.state().strip.tabs.len(), 1);
    let fresh = last.state().strip.tabs[0].id;
    assert!(last.tab(fresh)?.is_blank());
    assert_eq!(last.web.created, [only]);
    Ok(())
}

#[test]
fn selecting_between_blank_tabs_and_pages_wakes_only_what_has_a_page() -> Res<()> {
    let mut w = W::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    let blank = w.open(json!({}))?;
    // The page tab is off screen now: a Background view. The blank tab has none.
    assert_eq!(w.tab(a)?.life, Life::Background);
    assert_eq!(w.web.live(), [a]);
    w.ui("tab.select", json!({ "id": a.0 }))?;
    w.ui("tab.select", json!({ "id": blank.0 }))?;
    assert_eq!(w.web.created, [a]);
    assert_eq!(w.tab(blank)?.life, Life::Record);
    // The sleeper leaves a blank tab alone (it holds nothing to give up).
    w.ui("tab.select", json!({ "id": a.0 }))?;
    w.clock.set(24 * 60 * 60_000);
    let slept = w.internal("tabs.tick", json!({}))?;
    assert_eq!(
        slept,
        json!({ "slept": [] }),
        "the page tab is selected, the blank has no view"
    );
    w.ui("tab.select", json!({ "id": blank.0 }))?;
    w.clock.set(48 * 60 * 60_000);
    let slept = w.internal("tabs.tick", json!({}))?;
    assert_eq!(slept, json!({ "slept": [a.0] }));
    assert_eq!(w.tab(blank)?.life, Life::Record);
    Ok(())
}

#[test]
fn a_blank_tab_that_goes_to_an_internal_page_has_no_view_to_give_up_and_makes_none() -> Res<()> {
    let mut w = W::new()?;
    let a = w.open(json!({}))?;
    w.ui("tab.navigate", json!({ "url": "emblem://history" }))?;
    assert_eq!(w.tab(a)?.life, Life::Internal);
    assert_eq!(w.view_effects(), 0, "the window draws an internal page");
    assert!(!w.tab(a)?.is_blank());
    // From there to a web page: the selected tab is given its view, at the address.
    w.ui("tab.navigate", json!({ "url": "https://a.example/" }))?;
    assert_eq!(w.web.created, [a]);
    Ok(())
}

#[test]
fn history_moves_and_the_page_commands_say_there_is_no_page_in_a_blank_tab() -> Res<()> {
    let mut w = W::new()?;
    w.open(json!({}))?;
    for cmd in ["tab.back", "tab.forward"] {
        assert_eq!(
            code(w.ui(cmd, json!({})))?,
            ErrorCode::Unavailable,
            "{cmd}"
        );
    }
    assert_eq!(w.view_effects(), 0);
    Ok(())
}

#[test]
fn a_blank_tab_is_not_loading_and_a_navigated_one_is() -> Res<()> {
    let mut w = W::new()?;
    let a = w.open(json!({}))?;
    assert!(!w.tab(a)?.loading);
    assert_eq!(w.tab(a)?.load_began, None);
    w.ui("tab.navigate", json!({ "url": "https://a.example/" }))?;
    assert!(w.tab(a)?.loading);
    w.web_event(WebEvent::LoadFinished { tab: a })?;
    assert!(!w.tab(a)?.loading);
    Ok(())
}
