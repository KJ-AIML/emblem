//! `tab.reopen {tab}` (P3e, History > Recently Closed): one entry of the reopen list, wherever it
//! is in it, the others kept in order; a tab the list does not hold is `NotFound`; without `tab`
//! the last one closed, as ⇧⌘T always did. Only the reopened tab gets a view (R1).

use std::error::Error;
use std::sync::Arc;

use emblem_domain::BrowserState;
use emblem_engine::{Call, Engine, EngineError, Outcome, Registry, cmds};
use emblem_primitives::{ErrorCode, TabId};
use emblem_testkit::{FakeClock, FakeHost, FakeWeb};
use serde_json::{Value, json};

type Res<T> = Result<T, Box<dyn Error>>;

struct W {
    engine: Engine,
    web: FakeWeb,
    host: FakeHost,
}

impl W {
    /// Five pages opened, then four closed (2, 3, 4, 5 in that order): the reopen list is
    /// `[2, 3, 4, 5]`, the newest last; 1 is left open.
    fn four_closed() -> Res<(W, [TabId; 5])> {
        let clock = Arc::new(FakeClock::new(0));
        let engine = Engine::new(
            Registry::build(cmds::all())?,
            BrowserState::default(),
            clock,
        );
        let mut w = W {
            engine,
            web: FakeWeb::new(),
            host: FakeHost::new(),
        };
        let mut ids = [TabId(0); 5];
        for (n, id) in ids.iter_mut().enumerate() {
            let out = w.ui(
                "tab.new",
                json!({ "url": format!("https://p{n}.example/") }),
            )?;
            *id = serde_json::from_value(out["id"].clone())?;
        }
        for id in &ids[1..] {
            w.ui("tab.close", json!({ "id": id.0 }))?;
        }
        assert_eq!(w.closed(), ids[1..].to_vec());
        Ok((w, ids))
    }

    fn ui(&mut self, id: &str, params: Value) -> Result<Value, EngineError> {
        let out = self
            .engine
            .execute(id, params, Call::ui(), &mut self.web, &mut self.host)?;
        match out {
            Outcome::Ready(v) => Ok(v),
            Outcome::Pending(r) => Err(EngineError::new(
                ErrorCode::Internal,
                format!("unexpected Pending({})", r.0),
            )),
        }
    }

    fn reopen(&mut self, tab: TabId) -> Result<TabId, EngineError> {
        let out = self.ui("tab.reopen", json!({ "tab": tab.0 }))?;
        serde_json::from_value(out["id"].clone())
            .map_err(|e| EngineError::new(ErrorCode::Internal, e.to_string()))
    }

    fn closed(&self) -> Vec<TabId> {
        let strip = &self.engine.snapshot().strip;
        strip.closed.iter().map(|c| c.tab.id).collect()
    }

    fn open_ids(&self) -> Vec<TabId> {
        let strip = &self.engine.snapshot().strip;
        strip.tabs.iter().map(|t| t.id).collect()
    }
}

#[test]
fn a_middle_entry_comes_back_where_it_was_and_the_rest_keep_their_order() -> Res<()> {
    let (mut w, [one, two, three, four, five]) = W::four_closed()?;
    let views = w.web.created.len();
    assert_eq!(w.reopen(three)?, three);
    assert_eq!(w.closed(), [two, four, five]);
    assert_eq!(w.engine.snapshot().strip.selected, Some(three));
    assert_eq!(w.open_ids(), [one, three]);
    // One view, for the tab that came back.
    assert_eq!(w.web.created[views..], [three]);
    Ok(())
}

#[test]
fn the_first_and_the_last_entry_come_back_too() -> Res<()> {
    let (mut w, [one, two, three, four, five]) = W::four_closed()?;
    // The oldest entry (first in the list).
    assert_eq!(w.reopen(two)?, two);
    assert_eq!(w.closed(), [three, four, five]);
    // The newest (last in the list), the one ⇧⌘T would bring.
    assert_eq!(w.reopen(five)?, five);
    assert_eq!(w.closed(), [three, four]);
    // Back at their places: each was closed second in the row (the ones after it went first).
    assert_eq!(w.open_ids(), [one, five, two]);
    Ok(())
}

#[test]
fn a_tab_not_in_the_list_is_not_found_and_changes_nothing() -> Res<()> {
    let (mut w, [one, two, three, four, five]) = W::four_closed()?;
    let views = w.web.created.len();
    // An id nobody had, and an open tab.
    for id in [TabId(999), one] {
        let err = w.reopen(id).err().ok_or("reopened")?;
        assert_eq!(err.code, ErrorCode::NotFound, "{id:?}");
        assert_eq!(err.message, "that tab is no longer in the list");
    }
    // A closed tab brought back by ⇧⌘T meanwhile: the menu's row for it is stale.
    w.ui("tab.reopen", json!({}))?;
    assert_eq!(w.closed(), [two, three, four]);
    let err = w.reopen(five).err().ok_or("reopened twice")?;
    assert_eq!(err.code, ErrorCode::NotFound);
    assert_eq!(w.closed(), [two, three, four]);
    assert_eq!(w.web.created.len(), views + 1, "only ⇧⌘T's tab got a view");
    Ok(())
}

#[test]
fn without_tab_the_newest_of_the_rest_comes_back() -> Res<()> {
    let (mut w, [_, two, three, four, five]) = W::four_closed()?;
    w.reopen(four)?;
    let out = w.ui("tab.reopen", json!({}))?;
    assert_eq!(out["id"], json!(five.0));
    assert_eq!(w.closed(), [two, three]);
    Ok(())
}

#[test]
fn with_nothing_closed_a_tab_is_not_found_and_the_last_is_unavailable() -> Res<()> {
    let (mut w, [_, two, three, four, five]) = W::four_closed()?;
    for id in [two, three, four, five] {
        w.reopen(id)?;
    }
    assert!(w.closed().is_empty());
    let err = w.reopen(two).err().ok_or("reopened")?;
    assert_eq!(err.code, ErrorCode::NotFound);
    let err = w.ui("tab.reopen", json!({})).err().ok_or("reopened")?;
    assert_eq!(
        (err.code, err.message.as_str()),
        (ErrorCode::Unavailable, "no closed tab to reopen")
    );
    Ok(())
}
