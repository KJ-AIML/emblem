//! A page that cannot be loaded (a wrong address, a name that does not resolve, a server that is
//! down, no network): the web engine reports `WebEvent::LoadFailed`, the tab remembers why
//! (`Tab::failed`), and the window says it while that tab is selected
//! (`BrowserState::selected_load_failure`). A background tab's failure is not said until the
//! person selects it; a later page, a new address, a reload, or the view going ends it. Nothing of
//! it is ever written (R4), a private tab's least of all.
//!
//! Through `Engine::execute` and `Engine::on_web_event` with the registry the app builds and the
//! fakes of `emblem-testkit`.

use std::error::Error;
use std::sync::Arc;

use emblem_domain::{BrowserState, Life, LoadFailure, Tab};
use emblem_engine::{Call, Engine, Outcome, Registry, WebEvent, cmds};
use emblem_primitives::{SiteUrl, TabId};
use emblem_testkit::{FakeClock, FakeHost, FakeWeb};
use serde_json::{Value, json};

type Res<T> = Result<T, Box<dyn Error>>;

struct W {
    engine: Engine,
    web: FakeWeb,
    host: FakeHost,
}

impl W {
    fn new() -> Res<W> {
        let clock = Arc::new(FakeClock::new(0));
        let engine = Engine::new(
            Registry::build(cmds::all())?,
            BrowserState::default(),
            clock,
        );
        Ok(W {
            engine,
            web: FakeWeb::new(),
            host: FakeHost::new(),
        })
    }

    fn ui(&mut self, id: &str, params: Value) -> Res<Value> {
        match self
            .engine
            .execute(id, params, Call::ui(), &mut self.web, &mut self.host)?
        {
            Outcome::Ready(v) => Ok(v),
            Outcome::Pending(r) => Err(format!("{id}: unexpected Pending({})", r.0).into()),
        }
    }

    fn open(&mut self, params: Value) -> Res<TabId> {
        let out = self.ui("tab.new", params)?;
        Ok(serde_json::from_value(out["id"].clone())?)
    }

    fn event(&mut self, e: WebEvent) -> Res<()> {
        Ok(self.engine.on_web_event(e, &mut self.web, &mut self.host)?)
    }

    fn fail(&mut self, tab: TabId, url: &str, why: LoadFailure) -> Res<()> {
        self.event(WebEvent::LoadFailed {
            tab,
            url: Some(SiteUrl::parse(url)?),
            why,
        })?;
        // As the web engine does: the load is over too.
        self.event(WebEvent::LoadFinished { tab })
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

    /// What the window would say now: the selected tab, why, and the host of the address.
    fn said(&self) -> Option<(TabId, LoadFailure, Option<String>)> {
        self.state().selected_load_failure().map(|(tab, f)| {
            let host = f
                .url
                .as_ref()
                .and_then(SiteUrl::host_str)
                .map(str::to_owned);
            (tab, f.why, host)
        })
    }
}

#[test]
fn a_failed_load_reaches_the_selected_tab_and_waits_in_a_background_one() -> Res<()> {
    let mut w = W::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    let b = w.open(json!({ "url": "https://b.example/" }))?;
    assert_eq!(w.state().strip.selected, Some(b));
    assert_eq!(w.tab(a)?.life, Life::Background);

    // The background tab's load fails: it remembers it, and nothing is said.
    w.fail(a, "http://127.0.0.1:9/", LoadFailure::Refused)?;
    assert!(w.tab(a)?.failed.is_some());
    assert_eq!(w.said(), None);

    // The selected tab's fails: said, with the host of the address that failed.
    w.ui(
        "tab.navigate",
        json!({ "url": "https://nowhere.invalid/x?q=1" }),
    )?;
    let written = w.host.persisted.len();
    w.fail(b, "https://nowhere.invalid/x?q=1", LoadFailure::NotFound)?;
    // Nothing of a failure is ever written (the address the person typed is the session's, as
    // before; the failure adds nothing).
    assert_eq!(w.host.persisted.len(), written, "{:?}", w.host.persisted);
    assert_eq!(
        w.said(),
        Some((b, LoadFailure::NotFound, Some("nowhere.invalid".to_owned())))
    );
    // The address field keeps what was typed: the tab is at the address it was sent to.
    assert_eq!(
        w.tab(b)?.url.as_ref().map(SiteUrl::as_str),
        Some("https://nowhere.invalid/x?q=1")
    );
    assert!(!w.tab(b)?.loading, "the load is over");

    // The person selects the background tab: its failure is the one said now.
    w.ui("tab.select", json!({ "id": a.0 }))?;
    assert_eq!(
        w.said(),
        Some((a, LoadFailure::Refused, Some("127.0.0.1".to_owned())))
    );

    Ok(())
}

#[test]
fn a_later_page_ends_the_failure_so_nothing_stale_is_said() -> Res<()> {
    let mut w = W::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    w.fail(a, "https://a.example/", LoadFailure::TimedOut)?;
    assert!(w.said().is_some());

    // The page commits after all (a retry by the page, a link): the failure is over.
    w.event(WebEvent::Committed {
        tab: a,
        url: SiteUrl::parse("https://a.example/")?,
    })?;
    assert_eq!(w.said(), None);

    // A new address the person asked for ends it too, before anything loads.
    w.fail(a, "https://a.example/", LoadFailure::Offline)?;
    w.ui("tab.navigate", json!({ "url": "https://c.example/" }))?;
    assert_eq!(w.said(), None);

    // So does a reload.
    w.fail(a, "https://c.example/", LoadFailure::Other)?;
    w.ui("tab.reload", json!({}))?;
    assert_eq!(w.said(), None);
    Ok(())
}

#[test]
fn a_late_report_for_a_tab_with_no_view_changes_nothing() -> Res<()> {
    let mut w = W::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    let b = w.open(json!({}))?;
    // A blank tab has no view, so no load that could fail; nor has a tab that is not there.
    w.fail(b, "https://a.example/", LoadFailure::Refused)?;
    w.event(WebEvent::LoadFailed {
        tab: TabId(99),
        url: None,
        why: LoadFailure::Refused,
    })?;
    assert_eq!(w.said(), None);
    assert_eq!(w.state().load_failures, 0);
    assert!(w.tab(a)?.failed.is_none());
    Ok(())
}

#[test]
fn a_private_tab_is_told_the_same_and_nothing_reaches_the_disk() -> Res<()> {
    let mut w = W::new()?;
    let p = w.open(json!({ "url": "https://private-marker.example/", "private": true }))?;
    let before = w.host.persisted.len();
    w.fail(p, "https://private-marker.example/", LoadFailure::NotFound)?;
    assert_eq!(
        w.said(),
        Some((
            p,
            LoadFailure::NotFound,
            Some("private-marker.example".to_owned())
        ))
    );
    assert_eq!(w.host.persisted.len(), before, "{:?}", w.host.persisted);
    Ok(())
}
