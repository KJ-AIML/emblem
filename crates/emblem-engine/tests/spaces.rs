//! Spaces (P5), through `Engine::execute` and `Engine::on_web_event` with the real registry and the
//! fakes of `emblem-testkit`: `space.*` and `tab.moveToSpace`, the swap of the current strip, the
//! session of every space, the sleeper that walks the parked strips, the data store of each view,
//! and the guards that keep a command on the current space's tabs.
//!
//! Every step checks that the state tells the truth about the web views (R1): the tabs that have
//! one are exactly the tabs the web engine holds a live view for, in any space; only the selected tab
//! of the current space is `Active`; a parked strip has no `Active` tab.

use std::collections::BTreeSet;
use std::error::Error;
use std::sync::Arc;

use emblem_blueprint::{Flags, NewTabSettings, NewTabShortcut, Settings};
use emblem_domain::{BrowserState, Life, Space, Spaces, Tab};
use emblem_engine::{Call, Effect, Engine, EngineError, Outcome, Registry, WebEvent, cmds};
use emblem_primitives::{DownloadId, ErrorCode, ProfileId, SpaceId, StoreKey, TabId};
use emblem_store::Record;
use emblem_testkit::{FakeClock, FakeHost, FakeWeb};
use serde_json::{Value, json};

type Res<T> = Result<T, Box<dyn Error>>;

const MIN: u64 = 60_000;

fn sid(n: u64) -> SpaceId {
    SpaceId::from_raw(n)
}

fn space(id: u64, name: &str, shares: bool) -> Space {
    Space {
        id: sid(id),
        name: name.to_owned(),
        icon: "💼".to_owned(),
        shares_sign_ins: shares,
        agent: false,
        accent: 0,
        new_tab: None,
    }
}

struct W {
    engine: Engine,
    web: FakeWeb,
    host: FakeHost,
    clock: Arc<FakeClock>,
}

impl W {
    /// Three spaces: Personal (1), Work (2, shares the profile's sign-ins), Play (3, signed out).
    /// `on` is the `spaces` flag; the world is a real one, not a test world.
    fn new(on: bool) -> Res<W> {
        W::with(on, false, 3)
    }

    fn with(on: bool, test_world: bool, spaces: u64) -> Res<W> {
        let mut list = vec![space(1, "Personal", true)];
        for n in 2..=spaces {
            list.push(space(n, &format!("Space {n}"), n != 3));
        }
        let state = BrowserState {
            settings: Settings {
                flags: Flags {
                    spaces: on,
                    ..Flags::default()
                },
                ..Settings::default()
            },
            spaces: Spaces::from_parts(list, SpaceId::FIRST),
            world_is_test: test_world,
            ..BrowserState::default()
        };
        let clock = Arc::new(FakeClock::new(1_000));
        Ok(W {
            engine: Engine::new(Registry::build(cmds::all())?, state, clock.clone()),
            web: FakeWeb::new(),
            host: FakeHost::new(),
            clock,
        })
    }

    /// Personal and Work, the first current. Space 1: a pin and `a.test` (selected). Space 2: a
    /// pin, `b1.test` and `b2.test` (selected). Space 3: nothing.
    fn standard() -> Res<W> {
        let mut w = W::new(true)?;
        w.restore(session(
            1,
            &[("pin1.test", true), ("a.test", false)],
            Some(1),
            vec![(
                2,
                vec![("pin2.test", true), ("b1.test", false), ("b2.test", false)],
                Some(2),
            )],
        ))?;
        Ok(w)
    }

    fn state(&self) -> &BrowserState {
        self.engine.snapshot()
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

    fn restore(&mut self, doc: Value) -> Result<Value, EngineError> {
        self.internal("session.restore", json!({ "doc": doc }))
    }

    fn web_event(&mut self, e: WebEvent) -> Result<(), EngineError> {
        let out = self.engine.on_web_event(e, &mut self.web, &mut self.host);
        self.views_agree()?;
        out
    }

    /// R1, for every space: the views the state says there are are the views there are.
    fn views_agree(&self) -> Result<(), EngineError> {
        let st = self.state();
        let mut in_state: Vec<TabId> = st
            .tabs_everywhere()
            .filter(|t| t.life.has_view())
            .map(|t| t.id)
            .collect();
        in_state.sort();
        let fail = |what: String| Err(EngineError::new(ErrorCode::Internal, what));
        if in_state != self.web.live() || !self.web.overwritten.is_empty() {
            return fail(format!(
                "views disagree: state {in_state:?}, web engine {:?}, made over a live view {:?}",
                self.web.live(),
                self.web.overwritten
            ));
        }
        let wrong: Vec<TabId> = st
            .tabs_everywhere()
            .filter(|t| t.life.has_view() != t.surface.is_some())
            .map(|t| t.id)
            .collect();
        if !wrong.is_empty() {
            return fail(format!("surface and life disagree for {wrong:?}"));
        }
        // Only the selected tab of the current space is on screen.
        let active: Vec<TabId> = st
            .tabs_everywhere()
            .filter(|t| t.life == Life::Active)
            .map(|t| t.id)
            .collect();
        let want: Vec<TabId> = st
            .strip
            .selected_tab()
            .filter(|t| t.life.has_view())
            .map(|t| t.id)
            .into_iter()
            .collect();
        if active != want {
            return fail(format!("Active tabs {active:?}, the shown tab is {want:?}"));
        }
        // No tab id in two strips; every parked strip belongs to a space that is there.
        let mut seen = BTreeSet::new();
        for t in st.tabs_everywhere() {
            if !seen.insert(t.id) {
                return fail(format!("tab {} is in two strips", t.id.0));
            }
        }
        if let Some(gone) = st.parked.keys().find(|id| st.spaces.get(**id).is_none()) {
            return fail(format!(
                "a strip is parked under the space {gone}, which is gone"
            ));
        }
        if !self.engine.last_effect_errors().is_empty() {
            return fail(format!(
                "effect errors {:?}",
                self.engine.last_effect_errors()
            ));
        }
        Ok(())
    }

    fn hosts(strip: &emblem_domain::Strip) -> Vec<String> {
        strip
            .tabs
            .iter()
            .map(|t| t.host().unwrap_or("blank").to_owned())
            .collect()
    }

    fn here(&self) -> Vec<String> {
        W::hosts(&self.state().strip)
    }

    fn parked(&self, space: u64) -> Vec<String> {
        self.state()
            .parked
            .get(&sid(space))
            .map(W::hosts)
            .unwrap_or_default()
    }

    fn selected(&self) -> Option<String> {
        self.state()
            .strip
            .selected_tab()
            .map(|t| t.host().unwrap_or("blank").to_owned())
    }

    fn tab(&self, host: &str) -> Res<Tab> {
        self.state()
            .tabs_everywhere()
            .find(|t| t.host() == Some(host))
            .cloned()
            .ok_or_else(|| format!("no tab on {host}").into())
    }

    fn id(&self, host: &str) -> Res<TabId> {
        Ok(self.tab(host)?.id)
    }

    fn life(&self, host: &str) -> Res<Life> {
        Ok(self.tab(host)?.life)
    }

    fn current(&self) -> SpaceId {
        self.state().spaces.current()
    }

    /// The `CreateView` effects since the web engine was handed the first, as (host or blank, store).
    fn created_with(&self) -> Vec<(String, StoreKey)> {
        self.web
            .applied
            .iter()
            .filter_map(|e| match e {
                Effect::CreateView { url, store, .. } => Some((
                    url.as_ref()
                        .and_then(|u| u.host_str())
                        .unwrap_or("blank")
                        .to_owned(),
                    store.clone(),
                )),
                _ => None,
            })
            .collect()
    }

    /// The last session record the host was handed.
    fn last_session(&self) -> Res<emblem_domain::SessionDoc> {
        self.host
            .persisted
            .iter()
            .rev()
            .find_map(|r| match r {
                Record::Session(doc) => Some(doc.clone()),
                _ => None,
            })
            .ok_or_else(|| "no session was written".into())
    }

    fn last_spaces(&self) -> Res<emblem_store::SpacesDoc> {
        self.host
            .persisted
            .iter()
            .rev()
            .find_map(|r| match r {
                Record::Spaces(doc) => Some(doc.clone()),
                _ => None,
            })
            .ok_or_else(|| "no list of spaces was written".into())
    }
}

fn tabs_json(list: &[(&str, bool)]) -> Value {
    Value::Array(
        list.iter()
            .map(|(host, pin)| json!({ "url": format!("https://{host}/"), "title": host, "pinned": pin }))
            .collect(),
    )
}

/// The other spaces of a session document: each one's id, its tabs (host, pinned) and its selection.
type OtherSpaces<'a> = Vec<(u64, Vec<(&'a str, bool)>, Option<usize>)>;

/// A session document: `here` are the tabs of space `current`, `others` those of the other spaces.
fn session(
    current: u64,
    here: &[(&str, bool)],
    selected: Option<usize>,
    others: OtherSpaces<'_>,
) -> Value {
    let spaces: Vec<Value> = others
        .iter()
        .map(|(id, tabs, selected)| json!({ "id": id, "tabs": tabs_json(tabs), "selected": selected }))
        .collect();
    json!({
        "version": 1,
        "tabs": tabs_json(here),
        "selected": selected,
        "current_space": current,
        "spaces": spaces,
    })
}

fn code<T>(r: Result<T, EngineError>) -> Result<ErrorCode, Box<dyn Error>> {
    match r {
        Ok(_) => Err("the call was accepted".into()),
        Err(e) => Ok(e.code),
    }
}

// ---- the session: every space comes back, and one view is made -----------------------------------

#[test]
fn fifty_tabs_over_five_spaces_restore_with_one_view() -> Res<()> {
    let mut w = W::with(true, false, 5)?;
    let tabs_of = |space: u64| -> Value {
        Value::Array(
            (0..10)
                .map(|i| {
                    let host = format!("s{space}t{i}.test");
                    json!({ "url": format!("https://{host}/"), "title": host, "pinned": i == 0 })
                })
                .collect(),
        )
    };
    let others: Vec<Value> = [1u64, 2, 4, 5]
        .iter()
        .map(|s| json!({ "id": s, "tabs": tabs_of(*s), "selected": 2 }))
        .collect();
    let doc = json!({
        "version": 1,
        "tabs": tabs_of(3),
        "selected": 4,
        "current_space": 3,
        "spaces": others,
    });
    w.restore(doc)?;
    assert_eq!(w.state().tabs_everywhere().count(), 50);
    assert_eq!(
        w.web.created.len(),
        1,
        "R1: only the selected tab of the current space"
    );
    assert_eq!(w.web.live().len(), 1);
    assert_eq!(w.current(), sid(3));
    assert_eq!(w.state().parked.len(), 4);
    for t in w.state().tabs_everywhere() {
        let shown = Some(t.id) == w.state().strip.selected;
        assert_eq!(t.life.has_view(), shown, "{:?}", t.host());
    }
    Ok(())
}

#[test]
fn a_session_from_before_spaces_restores_into_the_first_space() -> Res<()> {
    let mut w = W::new(true)?;
    // The list says the second space was current, as a profile that had spaces turned on once.
    let spaces = w.state().spaces.list().to_vec();
    w.engine = Engine::new(
        Registry::build(cmds::all())?,
        BrowserState {
            spaces: Spaces::from_parts(spaces, sid(2)),
            settings: w.state().settings.clone(),
            ..BrowserState::default()
        },
        w.clock.clone(),
    );
    let old = json!({
        "version": 1,
        "tabs": [
            { "url": "https://a.test/", "title": "A", "pinned": false },
            { "url": "https://b.test/", "title": "B", "pinned": false },
        ],
        "selected": 1,
    });
    let answer = w.restore(old)?;
    assert_eq!(answer["tabs"], 2);
    assert_eq!(
        w.current(),
        SpaceId::FIRST,
        "an old document is the first space's"
    );
    assert_eq!(w.here(), ["a.test", "b.test"]);
    assert_eq!(w.selected().as_deref(), Some("b.test"));
    assert!(w.state().parked.is_empty());
    assert_eq!(w.web.created.len(), 1);
    Ok(())
}

#[test]
fn the_saved_current_space_reopens_and_the_others_are_parked_without_views() -> Res<()> {
    let mut w = W::new(true)?;
    w.restore(session(
        2,
        &[("b1.test", false), ("b2.test", false)],
        Some(0),
        vec![(1, vec![("a.test", false), ("a2.test", false)], Some(1))],
    ))?;
    assert_eq!(w.current(), sid(2));
    assert_eq!(w.here(), ["b1.test", "b2.test"]);
    assert_eq!(w.selected().as_deref(), Some("b1.test"));
    assert_eq!(w.parked(1), ["a.test", "a2.test"]);
    assert_eq!(w.state().parked[&sid(1)].selected, Some(w.id("a2.test")?));
    assert_eq!(w.life("a2.test")?, Life::Record);
    assert_eq!(w.web.created.len(), 1);
    // The list of spaces on disk says the same space is current.
    assert_eq!(w.last_spaces()?.current, sid(2));
    Ok(())
}

#[test]
fn a_saved_current_space_that_is_gone_falls_back_to_the_first_and_keeps_every_tab() -> Res<()> {
    let mut w = W::new(true)?;
    w.restore(session(
        9,
        &[("old.test", false)],
        Some(0),
        vec![(1, vec![("a.test", false)], Some(0))],
    ))?;
    assert_eq!(w.current(), SpaceId::FIRST);
    assert_eq!(
        w.here(),
        ["a.test", "old.test"],
        "its own tabs, then the gone space's"
    );
    assert_eq!(w.selected().as_deref(), Some("a.test"));
    Ok(())
}

#[test]
fn with_the_flag_off_at_boot_the_first_space_shows_and_a_save_still_has_the_others() -> Res<()> {
    let mut w = W::new(false)?;
    w.restore(session(
        2,
        &[("b1.test", false)],
        Some(0),
        vec![(1, vec![("a.test", false)], Some(0))],
    ))?;
    assert_eq!(
        w.current(),
        SpaceId::FIRST,
        "with the flag off the first space is the one shown"
    );
    assert_eq!(w.here(), ["a.test"]);
    assert_eq!(w.parked(2), ["b1.test"]);
    // A tab is opened: the session written has the space that is not shown too, under its id.
    w.ui("tab.new", json!({ "url": "https://new.test/" }))?;
    let doc = w.last_session()?;
    assert_eq!(doc.current_space, SpaceId::FIRST);
    assert_eq!(doc.tabs.len(), 2);
    assert_eq!(doc.spaces.len(), 1);
    assert_eq!(doc.spaces[0].id, sid(2));
    assert_eq!(
        doc.spaces[0].tabs[0].url.as_ref().map(|u| u.as_str()),
        Some("https://b1.test/")
    );
    // And the space commands answer that they are off.
    assert_eq!(
        code(w.ui("space.enter", json!({ "space": 2 })))?,
        ErrorCode::Unavailable
    );
    Ok(())
}

#[test]
fn a_parked_space_is_restored_into_an_empty_session_only_once() -> Res<()> {
    let mut w = W::standard()?;
    assert_eq!(
        code(w.restore(session(1, &[], None, vec![])))?,
        ErrorCode::Unavailable,
        "the session is restored once"
    );
    Ok(())
}

// ---- entering a space ----------------------------------------------------------------------------

#[test]
fn entering_and_leaving_a_space_keeps_each_spaces_tabs_and_selection() -> Res<()> {
    let mut w = W::standard()?;
    assert_eq!(w.here(), ["pin1.test", "a.test"]);
    w.ui("space.enter", json!({ "space": 2 }))?;
    assert_eq!(w.current(), sid(2));
    assert_eq!(w.here(), ["pin2.test", "b1.test", "b2.test"]);
    assert_eq!(
        w.selected().as_deref(),
        Some("b2.test"),
        "the remembered tab"
    );
    assert_eq!(w.parked(1), ["pin1.test", "a.test"]);
    w.ui("space.enter", json!({ "space": 1 }))?;
    assert_eq!(w.here(), ["pin1.test", "a.test"]);
    assert_eq!(w.selected().as_deref(), Some("a.test"));
    assert_eq!(w.parked(2), ["pin2.test", "b1.test", "b2.test"]);
    Ok(())
}

#[test]
fn entering_a_space_wakes_its_remembered_tab_and_only_that_one() -> Res<()> {
    let mut w = W::standard()?;
    assert_eq!(w.web.live().len(), 1);
    let answer = w.ui("space.enter", json!({ "space": 2 }))?;
    assert_eq!(answer["space"], 2);
    assert_eq!(answer["changed"], true);
    assert_eq!(answer["selected"], json!(w.id("b2.test")?));
    assert_eq!(w.life("b2.test")?, Life::Active);
    assert_eq!(w.life("b1.test")?, Life::Record);
    assert_eq!(w.life("pin2.test")?, Life::Record);
    // The tab left stays alive in the background until its time (it is not a pin).
    assert_eq!(w.life("a.test")?, Life::Background);
    assert_eq!(w.web.live().len(), 2);
    Ok(())
}

#[test]
fn entering_the_space_you_are_in_changes_nothing() -> Res<()> {
    let mut w = W::standard()?;
    let before = w.state().strip.clone();
    let answer = w.ui("space.enter", json!({ "space": 1 }))?;
    assert_eq!(answer["changed"], false);
    assert_eq!(w.state().strip, before);
    assert_eq!(
        code(w.ui("space.enter", json!({ "space": 9 })))?,
        ErrorCode::NotFound
    );
    Ok(())
}

#[test]
fn entering_an_empty_space_opens_a_blank_tab() -> Res<()> {
    let mut w = W::standard()?;
    let before = w.created_with().len();
    w.ui("space.enter", json!({ "space": 3 }))?;
    assert_eq!(w.current(), sid(3));
    assert_eq!(w.here(), ["blank"]);
    // A blank tab has no web view until its first navigation (P6); R1 holds: no view, a Record.
    assert_eq!(
        w.state().strip.selected_tab().map(|t| t.life),
        Some(Life::Record)
    );
    assert!(
        w.state()
            .strip
            .selected_tab()
            .is_some_and(|t| t.url.is_none())
    );
    assert_eq!(w.created_with().len(), before, "no view for the blank tab");
    // The window put the keyboard in the address field, as for any new blank tab.
    assert!(w.web.applied.contains(&Effect::FocusField));
    // Space 3 is signed out: the first address makes the view, on that space's own store.
    w.ui("tab.navigate", json!({ "url": "https://first3.test/" }))?;
    assert_eq!(
        w.created_with().get(before..),
        Some(
            [(
                "first3.test".to_owned(),
                StoreKey::Space(ProfileId::personal(), sid(3))
            )]
            .as_slice()
        )
    );
    assert_eq!(
        w.state().strip.selected_tab().map(|t| t.life),
        Some(Life::Active)
    );
    Ok(())
}

#[test]
fn a_space_with_only_pins_and_no_selection_opens_a_blank_tab_beside_them() -> Res<()> {
    let mut w = W::new(true)?;
    w.restore(session(
        1,
        &[("a.test", false)],
        Some(0),
        vec![(2, vec![("pin.test", true)], None)],
    ))?;
    w.ui("space.enter", json!({ "space": 2 }))?;
    assert_eq!(w.here(), ["pin.test", "blank"]);
    assert_eq!(w.selected().as_deref(), Some("blank"));
    Ok(())
}

#[test]
fn a_space_that_remembers_no_tab_enters_its_first_tab_that_is_not_a_pin() -> Res<()> {
    let mut w = W::new(true)?;
    w.restore(session(
        1,
        &[("a.test", false)],
        Some(0),
        vec![(
            2,
            vec![("pin.test", true), ("x.test", false), ("y.test", false)],
            None,
        )],
    ))?;
    w.ui("space.enter", json!({ "space": 2 }))?;
    assert_eq!(w.selected().as_deref(), Some("x.test"));
    assert_eq!(w.life("x.test")?, Life::Active);
    assert_eq!(w.life("y.test")?, Life::Record);
    Ok(())
}

#[test]
fn entering_a_space_writes_the_list_of_spaces_and_the_session() -> Res<()> {
    let mut w = W::standard()?;
    w.host.persisted.clear();
    w.ui("space.enter", json!({ "space": 2 }))?;
    assert_eq!(w.last_spaces()?.current, sid(2));
    let doc = w.last_session()?;
    assert_eq!(doc.current_space, sid(2));
    assert_eq!(doc.tabs.len(), 3);
    assert_eq!(doc.spaces.len(), 1);
    assert_eq!(doc.spaces[0].id, sid(1));
    Ok(())
}

#[test]
fn next_prev_and_enter_index_walk_the_list_of_spaces() -> Res<()> {
    let mut w = W::standard()?;
    w.ui("space.next", json!({}))?;
    assert_eq!(w.current(), sid(2));
    w.ui("space.next", json!({}))?;
    assert_eq!(w.current(), sid(3));
    w.ui("space.next", json!({}))?;
    assert_eq!(w.current(), sid(1), "wraps");
    w.ui("space.prev", json!({}))?;
    assert_eq!(w.current(), sid(3), "wraps back");
    w.ui("space.enterIndex", json!({ "index": 2 }))?;
    assert_eq!(w.current(), sid(2));
    let past = w.ui("space.enterIndex", json!({ "index": 9 }))?;
    assert_eq!(past["changed"], false, "no ninth space: nothing happens");
    assert_eq!(w.current(), sid(2));
    assert_eq!(
        code(w.ui("space.enterIndex", json!({ "index": 0 })))?,
        ErrorCode::BadParams
    );
    assert_eq!(
        code(w.ui("space.enterIndex", json!({ "index": 10 })))?,
        ErrorCode::BadParams
    );
    Ok(())
}

// ---- pins and the sleeper ------------------------------------------------------------------------

#[test]
fn leaving_a_space_puts_its_pins_to_sleep_at_once_and_the_other_tabs_wait_for_the_timer() -> Res<()>
{
    let mut w = W::standard()?;
    // Wake the pin and open another tab in the background of space 1: three views.
    let pin = w.id("pin1.test")?;
    w.ui("tab.select", json!({ "id": pin }))?;
    let other = w.ui(
        "tab.new",
        json!({ "url": "https://c.test/", "background": true }),
    )?;
    assert!(other["id"].is_u64());
    w.ui("tab.select", json!({ "id": w.id("a.test")? }))?;
    assert_eq!(w.life("pin1.test")?, Life::Background);
    assert_eq!(w.life("c.test")?, Life::Background);

    w.ui("space.enter", json!({ "space": 2 }))?;
    assert_eq!(
        w.life("pin1.test")?,
        Life::Sleeping,
        "a pin of a space left sleeps at once"
    );
    assert!(
        w.web.applied.contains(&Effect::DestroyView {
            tab: pin,
            snapshot: true
        }),
        "with a snapshot, so it can come back"
    );
    assert_eq!(
        w.life("c.test")?,
        Life::Background,
        "the others wait for the timer"
    );
    assert_eq!(w.life("a.test")?, Life::Background);

    // Fifteen minutes later the tick walks the parked strip too.
    w.clock.advance(15 * MIN);
    let slept = w.internal("tabs.tick", json!({}))?;
    let mut slept: Vec<u64> = serde_json::from_value(slept["slept"].clone())?;
    slept.sort_unstable();
    let mut want = vec![w.id("a.test")?.0, w.id("c.test")?.0];
    want.sort_unstable();
    assert_eq!(
        slept, want,
        "the tab left on screen and the one behind it, both in the parked strip"
    );
    assert_eq!(w.life("a.test")?, Life::Sleeping);
    assert_eq!(w.life("c.test")?, Life::Sleeping);
    assert_eq!(
        w.life("b2.test")?,
        Life::Active,
        "the tab on screen is never slept"
    );
    Ok(())
}

#[test]
fn a_pin_with_a_reason_to_stay_awake_is_not_put_to_sleep_when_its_space_is_left() -> Res<()> {
    // `pin1.test` is a keep-awake site (the same exemption as the sleeper's).
    let mut w = W::new(true)?;
    w.engine = Engine::new(
        Registry::build(cmds::all())?,
        BrowserState {
            settings: Settings {
                keep_awake_hosts: ["pin1.test".to_owned()].into(),
                flags: Flags {
                    spaces: true,
                    ..Flags::default()
                },
                ..Settings::default()
            },
            spaces: w.state().spaces.clone(),
            ..BrowserState::default()
        },
        w.clock.clone(),
    );
    w.restore(session(
        1,
        &[("pin1.test", true), ("pin3.test", true), ("a.test", false)],
        Some(2),
        vec![(2, vec![("b.test", false)], Some(0))],
    ))?;
    for host in ["pin1.test", "pin3.test"] {
        w.ui("tab.select", json!({ "id": w.id(host)? }))?;
    }
    w.ui("tab.select", json!({ "id": w.id("a.test")? }))?;
    w.ui("space.enter", json!({ "space": 2 }))?;
    assert_eq!(w.life("pin1.test")?, Life::Background, "kept awake");
    assert_eq!(w.life("pin3.test")?, Life::Sleeping, "the other pin sleeps");
    Ok(())
}

#[test]
fn the_pressure_sleeper_walks_the_parked_strips_too() -> Res<()> {
    let mut w = W::standard()?;
    w.ui("space.enter", json!({ "space": 2 }))?;
    assert_eq!(w.life("a.test")?, Life::Background);
    w.internal("tabs.memoryPressure", json!({ "level": "critical" }))?;
    assert_eq!(w.life("a.test")?, Life::Sleeping);
    assert_eq!(w.life("b2.test")?, Life::Active);
    Ok(())
}

// ---- the data store of each view -----------------------------------------------------------------

#[test]
fn a_view_is_made_on_the_store_of_the_space_its_tab_is_in() -> Res<()> {
    let mut w = W::standard()?;
    // Space 3 is signed out: its blank tab has no view (P6), and its first page is on its own store.
    w.ui("space.enter", json!({ "space": 3 }))?;
    w.ui("tab.navigate", json!({ "url": "https://first3.test/" }))?;
    // Back in space 2 (shares): the remembered tab wakes on the profile's store.
    w.ui("space.enter", json!({ "space": 2 }))?;
    let made = w.created_with();
    assert_eq!(made[0], ("a.test".to_owned(), StoreKey::World));
    assert_eq!(
        made[1],
        (
            "first3.test".to_owned(),
            StoreKey::Space(ProfileId::personal(), sid(3))
        )
    );
    assert_eq!(made.last(), Some(&("b2.test".to_owned(), StoreKey::World)));
    Ok(())
}

// ---- space.new, rename, icon, move, delete -------------------------------------------------------

#[test]
fn a_new_space_gets_the_next_icon_and_a_name_enters_and_shares_sign_ins() -> Res<()> {
    let mut w = W::standard()?;
    let before = w.created_with().len();
    let answer = w.ui("space.new", json!({}))?;
    assert_eq!(answer["space"], 4);
    assert_eq!(answer["changed"], true);
    let spaces = w.state().spaces.clone();
    assert_eq!(spaces.current(), sid(4), "a new space is entered");
    let new = spaces.get(sid(4)).ok_or("no space 4")?;
    assert_eq!(new.name, "Space 4");
    assert_eq!(
        new.icon, "🏠",
        "the first icon of the palette that no space has"
    );
    assert!(new.shares_sign_ins);
    assert_eq!(w.here(), ["blank"], "its blank tab");
    // Its blank tab has no view; its first page is on the profile's store (it shares).
    assert_eq!(w.created_with().len(), before);
    w.ui("tab.navigate", json!({ "url": "https://fresh4.test/" }))?;
    assert_eq!(
        w.created_with().last(),
        Some(&("fresh4.test".to_owned(), StoreKey::World))
    );
    assert_eq!(w.created_with().len(), before + 1, "one view, for the page");
    Ok(())
}

#[test]
fn a_new_signed_out_space_opens_its_blank_tab_on_a_store_of_its_own() -> Res<()> {
    let mut w = W::standard()?;
    w.ui(
        "space.new",
        json!({ "name": "  Banking ", "icon": "🏦", "sharesSignIns": false }),
    )?;
    let new = w.state().spaces.get(sid(4)).cloned().ok_or("no space 4")?;
    assert_eq!(
        (new.name.as_str(), new.icon.as_str(), new.shares_sign_ins),
        ("Banking", "🏦", false)
    );
    // The blank tab has no view (P6); its first page is on a store of the space's own.
    let before = w.created_with().len();
    w.ui("tab.navigate", json!({ "url": "https://bank.test/" }))?;
    assert_eq!(
        w.created_with().get(before..),
        Some(
            [(
                "bank.test".to_owned(),
                StoreKey::Space(ProfileId::personal(), sid(4))
            )]
            .as_slice()
        )
    );
    Ok(())
}

#[test]
fn a_space_name_and_icon_are_checked() -> Res<()> {
    let mut w = W::standard()?;
    for bad in [
        json!({ "name": "   " }),
        json!({ "name": "x".repeat(41) }),
        json!({ "name": "bad\nname" }),
        json!({ "icon": "word" }),
        json!({ "icon": "" }),
    ] {
        assert_eq!(
            code(w.ui("space.new", bad.clone()))?,
            ErrorCode::BadParams,
            "{bad}"
        );
    }
    assert_eq!(w.state().spaces.list().len(), 3, "nothing was made");
    assert_eq!(
        code(w.ui("space.rename", json!({ "name": "" })))?,
        ErrorCode::BadParams
    );
    assert_eq!(
        code(w.ui("space.setIcon", json!({ "icon": "ab" })))?,
        ErrorCode::BadParams
    );
    assert_eq!(
        code(w.ui("space.rename", json!({ "space": 9, "name": "x" })))?,
        ErrorCode::NotFound
    );
    Ok(())
}

#[test]
fn there_is_a_limit_to_the_spaces_a_script_can_make() -> Res<()> {
    let mut w = W::new(true)?;
    w.restore(session(1, &[("a.test", false)], Some(0), vec![]))?;
    let mut made = 0;
    let refused = loop {
        match w.script("space.new", json!({})) {
            Ok(_) => made += 1,
            Err(e) => break e,
        }
        if made > 100 {
            return Err("no limit".into());
        }
    };
    assert_eq!(refused.code, ErrorCode::Busy);
    assert_eq!(w.state().spaces.list().len(), 32);
    Ok(())
}

#[test]
fn the_cap_on_a_scripts_tabs_counts_every_space_not_only_the_one_shown() -> Res<()> {
    // Three spaces, a script keeps tabs in each (63 with the blank tabs it makes by entering the two
    // empty spaces, which are bench tabs too), opens a 64th, and the 65th is refused wherever the
    // script is: the cap is 64 for the whole window, not 64 for each space.
    let mut w = W::new(true)?;
    w.restore(session(1, &[("a.test", false)], Some(0), vec![]))?;
    let mut opened = 0;
    for (space, tabs) in [(1, 21), (2, 20), (3, 20)] {
        w.script("space.enter", json!({ "space": space }))?;
        for _ in 0..tabs {
            w.script(
                "tab.new",
                json!({ "url": format!("https://s-{opened}.test/") }),
            )?;
            opened += 1;
        }
    }
    w.script("tab.new", json!({ "url": "https://s-64.test/" }))?;
    for space in [3, 1, 2] {
        w.script("space.enter", json!({ "space": space }))?;
        let refused = w
            .script("tab.new", json!({ "url": "https://one-too-many.test/" }))
            .err()
            .ok_or("the 65th tab was opened")?;
        assert_eq!(refused.code, ErrorCode::Busy, "in space {space}");
    }
    // A tab the script closes in one space gives its place back in another.
    w.script("space.enter", json!({ "space": 1 }))?;
    let mine = w
        .state()
        .strip
        .tabs
        .iter()
        .find(|t| t.host() == Some("s-0.test"))
        .map(|t| t.id)
        .ok_or("no tab s-0")?;
    w.script("tab.close", json!({ "id": mine.0 }))?;
    w.script("space.enter", json!({ "space": 3 }))?;
    w.script("tab.new", json!({ "url": "https://fits-now.test/" }))?;
    assert_eq!(
        code(w.script("tab.new", json!({ "url": "https://again.test/" })))?,
        ErrorCode::Busy
    );
    Ok(())
}

#[test]
fn a_name_made_of_zero_width_characters_is_refused_and_one_with_them_is_cleaned() -> Res<()> {
    let mut w = W::standard()?;
    for blank in ["\u{200B}", "\u{202E}", "\u{FEFF}", " \u{2060}\u{00AD} "] {
        let before = w.state().spaces.list().len();
        assert_eq!(
            code(w.ui("space.new", json!({ "name": blank })))?,
            ErrorCode::BadParams,
            "{blank:?}"
        );
        assert_eq!(
            code(w.ui("space.rename", json!({ "space": 2, "name": blank })))?,
            ErrorCode::BadParams,
            "{blank:?}"
        );
        assert_eq!(w.state().spaces.list().len(), before);
    }
    w.ui(
        "space.rename",
        json!({ "space": 2, "name": "\u{202E}Wo\u{200B}rk\u{200D}" }),
    )?;
    assert_eq!(
        w.state().spaces.get(sid(2)).map(|s| s.name.as_str()),
        Some("Work")
    );
    Ok(())
}

#[test]
fn a_space_is_renamed_given_an_icon_and_moved_and_the_list_is_written() -> Res<()> {
    let mut w = W::standard()?;
    w.ui("space.rename", json!({ "space": 2, "name": " Job " }))?;
    w.ui("space.setIcon", json!({ "space": 2, "icon": "🚀" }))?;
    w.ui("space.move", json!({ "space": 2, "to": 0 }))?;
    let doc = w.last_spaces()?;
    let shape: Vec<(u64, String, String)> = doc
        .list
        .iter()
        .map(|s| (s.id.get(), s.name.clone(), s.icon.clone()))
        .collect();
    assert_eq!(shape[0], (2, "Job".to_owned(), "🚀".to_owned()));
    assert_eq!(shape[1].0, 1);
    assert_eq!(doc.current, sid(1), "none of that switches space");
    // No `space` means the current one.
    w.ui("space.rename", json!({ "name": "Home" }))?;
    assert_eq!(
        w.state().spaces.get(sid(1)).map(|s| s.name.as_str()),
        Some("Home")
    );
    Ok(())
}

#[test]
fn deleting_the_current_space_enters_the_first_one_and_closes_its_tabs() -> Res<()> {
    let mut w = W::standard()?;
    w.ui("space.enter", json!({ "space": 2 }))?;
    w.ui("tab.select", json!({ "id": w.id("b1.test")? }))?;
    let answer = w.ui("space.delete", json!({}))?;
    assert_eq!(answer["closed"], 3);
    assert_eq!(w.current(), SpaceId::FIRST);
    assert_eq!(w.here(), ["pin1.test", "a.test"]);
    assert_eq!(w.selected().as_deref(), Some("a.test"));
    assert!(w.state().spaces.get(sid(2)).is_none());
    assert!(w.state().parked.is_empty());
    assert!(w.tab("b1.test").is_err(), "its tabs are closed");
    // Every view of the deleted space is gone with it, and the one of space 1 woke.
    assert_eq!(w.web.live(), vec![w.id("a.test")?]);
    // The session on disk has nothing of it, and says the first space is current.
    let doc = w.last_session()?;
    assert_eq!(doc.current_space, SpaceId::FIRST);
    assert!(doc.spaces.is_empty());
    assert!(!format!("{doc:?}").contains("b1.test"));
    Ok(())
}

#[test]
fn deleting_a_parked_space_leaves_the_current_one_alone() -> Res<()> {
    let mut w = W::standard()?;
    let before = w.state().strip.clone();
    w.ui("space.delete", json!({ "space": 2 }))?;
    assert_eq!(w.current(), SpaceId::FIRST);
    assert_eq!(w.state().strip.tabs, before.tabs);
    assert!(w.state().spaces.get(sid(2)).is_none());
    assert!(w.state().parked.is_empty());
    assert_eq!(w.last_spaces()?.list.len(), 2);
    Ok(())
}

#[test]
fn the_first_space_cannot_be_deleted() -> Res<()> {
    let mut w = W::standard()?;
    assert_eq!(
        code(w.ui("space.delete", json!({ "space": 1 })))?,
        ErrorCode::Unavailable
    );
    w.ui("space.enter", json!({ "space": 2 }))?;
    assert_eq!(
        code(w.ui("space.delete", json!({ "space": 1 })))?,
        ErrorCode::Unavailable
    );
    assert!(w.state().spaces.get(SpaceId::FIRST).is_some());
    assert_eq!(w.parked(1), ["pin1.test", "a.test"]);
    Ok(())
}

#[test]
fn deleting_a_signed_out_space_erases_its_store_and_a_shared_one_erases_nothing() -> Res<()> {
    let mut w = W::standard()?;
    // Space 2 shares the profile's sign-ins: nothing of its own to erase.
    let answer = w.ui("space.delete", json!({ "space": 2 }))?;
    assert_eq!(answer["erased"], false);
    assert!(
        !w.web
            .applied
            .iter()
            .any(|e| matches!(e, Effect::EraseStore { .. })),
        "{:?}",
        w.web.applied
    );
    // Space 3 is signed out: its store is erased, after its views are gone (its blank tab has
    // none until it has a page: P6).
    w.ui("space.enter", json!({ "space": 3 }))?;
    w.ui("tab.navigate", json!({ "url": "https://third.test/" }))?;
    let answer = w.ui("space.delete", json!({}))?;
    assert_eq!(answer["erased"], true);
    let erase = Effect::EraseStore {
        key: StoreKey::Space(ProfileId::personal(), sid(3)),
    };
    let at = w
        .web
        .applied
        .iter()
        .position(|e| *e == erase)
        .ok_or("no EraseStore")?;
    let destroyed = w
        .web
        .applied
        .iter()
        .rposition(|e| matches!(e, Effect::DestroyView { .. }))
        .ok_or("no DestroyView")?;
    assert!(destroyed < at, "the views go before the store is erased");
    Ok(())
}

#[test]
fn the_tabs_of_a_deleted_space_do_not_go_to_the_reopen_list_and_its_awake_ones_lose_their_view()
-> Res<()> {
    let mut w = W::standard()?;
    w.ui("space.enter", json!({ "space": 2 }))?;
    w.ui("tab.select", json!({ "id": w.id("b1.test")? }))?;
    w.ui("space.enter", json!({ "space": 1 }))?;
    assert_eq!(
        w.life("b1.test")?,
        Life::Background,
        "an awake tab in a parked space"
    );
    let b1 = w.id("b1.test")?;
    w.ui("space.delete", json!({ "space": 2 }))?;
    assert!(w.web.destroyed.contains(&b1));
    assert!(
        w.state().strip.closed.is_empty(),
        "nothing to reopen from a deleted space"
    );
    assert_eq!(code(w.ui("tab.reopen", json!({})))?, ErrorCode::Unavailable);
    // And a space entered later does not have them either.
    assert!(w.state().find_tab(b1).is_none());
    Ok(())
}

#[test]
fn a_script_on_a_real_world_cannot_delete_a_space_but_a_test_world_can() -> Res<()> {
    let mut w = W::standard()?;
    assert_eq!(
        code(w.script("space.delete", json!({ "space": 2 })))?,
        ErrorCode::Unavailable
    );
    assert!(w.state().spaces.get(sid(2)).is_some());
    let mut t = W::with(true, true, 3)?;
    t.restore(session(1, &[("a.test", false)], Some(0), vec![]))?;
    t.script("space.delete", json!({ "space": 2 }))?;
    assert!(t.state().spaces.get(sid(2)).is_none());
    Ok(())
}

// ---- moving a tab --------------------------------------------------------------------------------

#[test]
fn a_tab_moves_to_another_space_without_going_there_and_the_neighbour_takes_its_place() -> Res<()> {
    let mut w = W::standard()?;
    let a = w.id("a.test")?;
    let answer = w.ui("tab.moveToSpace", json!({ "space": 2 }))?;
    assert_eq!(answer["tab"], json!(a));
    assert_eq!(answer["space"], 2);
    assert_eq!(
        answer["name"], "Space 2",
        "for the notice, `Moved to Space 2`"
    );
    assert_eq!(w.current(), SpaceId::FIRST);
    assert_eq!(w.here(), ["pin1.test"]);
    assert_eq!(
        w.selected().as_deref(),
        Some("pin1.test"),
        "the neighbour is shown"
    );
    assert_eq!(w.life("pin1.test")?, Life::Active);
    assert_eq!(w.parked(2), ["pin2.test", "b1.test", "b2.test", "a.test"]);
    assert_eq!(w.state().parked[&sid(2)].selected, Some(w.id("b2.test")?));
    // The same store (both share), so the view it had is still there.
    assert_eq!(w.life("a.test")?, Life::Background);
    // The session of both spaces has it in its place.
    let doc = w.last_session()?;
    assert_eq!(doc.tabs.len(), 1);
    assert_eq!(doc.spaces[0].tabs.len(), 4);
    Ok(())
}

#[test]
fn a_moved_pin_is_still_a_pin_and_sleeps_in_the_space_it_lands_in() -> Res<()> {
    let mut w = W::standard()?;
    let pin = w.id("pin1.test")?;
    w.ui("tab.select", json!({ "id": pin }))?;
    w.ui("tab.moveToSpace", json!({ "tab": pin, "space": 2 }))?;
    assert_eq!(
        w.parked(2),
        ["pin2.test", "pin1.test", "b1.test", "b2.test"]
    );
    assert!(w.state().parked[&sid(2)].get(pin).is_some_and(|t| t.pinned));
    assert_eq!(
        w.life("pin1.test")?,
        Life::Sleeping,
        "a pin in a space that is not shown sleeps"
    );
    Ok(())
}

#[test]
fn a_tab_moved_to_a_signed_out_space_gets_a_new_view_on_that_spaces_store() -> Res<()> {
    let mut w = W::standard()?;
    let a = w.id("a.test")?;
    w.ui("tab.moveToSpace", json!({ "tab": a, "space": 3 }))?;
    assert_eq!(
        w.life("a.test")?,
        Life::Record,
        "the old view was on another store"
    );
    assert!(w.web.destroyed.contains(&a));
    assert_eq!(w.parked(3), ["a.test"]);
    w.ui("space.enter", json!({ "space": 3 }))?;
    assert_eq!(
        w.created_with().last(),
        Some(&(
            "a.test".to_owned(),
            StoreKey::Space(ProfileId::personal(), sid(3))
        ))
    );
    Ok(())
}

#[test]
fn the_last_tab_of_a_space_can_move_and_the_window_is_not_left_empty() -> Res<()> {
    let mut w = W::new(true)?;
    w.restore(session(1, &[("only.test", false)], Some(0), vec![]))?;
    w.ui("tab.moveToSpace", json!({ "space": 2 }))?;
    assert_eq!(
        w.here(),
        ["blank"],
        "a blank tab, as when the last tab is closed"
    );
    assert_eq!(w.parked(2), ["only.test"]);
    // A script's call leaves it as it is: the strip may be empty.
    let mut s = W::new(true)?;
    s.restore(session(1, &[("only.test", false)], Some(0), vec![]))?;
    let bench = s.script("tab.new", json!({ "url": "https://bench.test/" }))?;
    s.script("tab.moveToSpace", json!({ "tab": bench["id"], "space": 2 }))?;
    assert_eq!(s.parked(2), ["bench.test"]);
    Ok(())
}

#[test]
fn a_blank_tab_moves_to_another_space_with_no_view_made_or_lost() -> Res<()> {
    let mut w = W::standard()?;
    // Space 3 is signed out: a blank tab here goes there, and is still blank when it arrives.
    w.ui("tab.new", json!({}))?;
    let blank = w.state().strip.selected.ok_or("nothing selected")?;
    let before = w.web.applied.len();
    w.ui("tab.moveToSpace", json!({ "tab": blank.0, "space": 3 }))?;
    assert!(
        w.web.applied[before..].iter().all(|e| !matches!(
            e,
            Effect::CreateView { .. } | Effect::DestroyView { .. } | Effect::RestoreView { .. }
        )),
        "{:?}",
        &w.web.applied[before..]
    );
    assert_eq!(w.parked(3), ["blank"]);
    assert_eq!(w.state().parked[&sid(3)].tabs[0].life, Life::Record);
    // Entering that space shows it: still no view, and the first page is on that space's store.
    let made = w.created_with().len();
    w.ui("space.enter", json!({ "space": 3 }))?;
    assert_eq!(w.created_with().len(), made);
    w.ui("tab.navigate", json!({ "url": "https://arrived.test/" }))?;
    assert_eq!(
        w.created_with().last(),
        Some(&(
            "arrived.test".to_owned(),
            StoreKey::Space(ProfileId::personal(), sid(3))
        ))
    );
    Ok(())
}

#[test]
fn a_private_tab_never_moves_and_is_in_no_session() -> Res<()> {
    let mut w = W::standard()?;
    let private = w.ui("tab.newPrivate", json!({}))?;
    let private = TabId(private["id"].as_u64().ok_or("no id")?);
    w.ui(
        "tab.navigate",
        json!({ "id": private, "url": "https://private-marker.test/" }),
    )?;
    assert_eq!(
        code(w.ui("tab.moveToSpace", json!({ "tab": private, "space": 2 })))?,
        ErrorCode::Unavailable
    );
    assert!(w.state().strip.get(private).is_some(), "it stayed");
    // Not in any session written, in this space or after a switch.
    w.ui("space.enter", json!({ "space": 2 }))?;
    w.ui("tab.new", json!({ "url": "https://other.test/" }))?;
    for record in &w.host.persisted {
        let text = format!("{record:?}");
        assert!(!text.contains("private-marker"), "{text}");
    }
    let doc = w.last_session()?;
    assert!(!format!("{doc:?}").contains("private-marker"));
    Ok(())
}

#[test]
fn a_tab_cannot_move_into_the_space_it_is_in_or_one_that_is_not_there() -> Res<()> {
    let mut w = W::standard()?;
    assert_eq!(
        code(w.ui("tab.moveToSpace", json!({ "space": 1 })))?,
        ErrorCode::Unavailable
    );
    assert_eq!(
        code(w.ui("tab.moveToSpace", json!({ "space": 9 })))?,
        ErrorCode::NotFound
    );
    assert_eq!(
        code(w.ui("tab.moveToSpace", json!({ "tab": 999, "space": 2 })))?,
        ErrorCode::NotFound
    );
    Ok(())
}

// ---- the flag ------------------------------------------------------------------------------------

#[test]
fn every_space_command_says_unavailable_with_the_flag_off() -> Res<()> {
    let mut w = W::new(false)?;
    w.restore(session(1, &[("a.test", false)], Some(0), vec![]))?;
    for (id, params) in [
        ("space.new", json!({})),
        ("space.rename", json!({ "name": "x" })),
        ("space.setIcon", json!({ "icon": "🚀" })),
        ("space.setAccent", json!({ "accent": 3 })),
        ("space.new", json!({ "accent": 3 })),
        ("space.move", json!({ "to": 1 })),
        ("space.delete", json!({ "space": 2 })),
        ("space.enter", json!({ "space": 2 })),
        ("space.enterIndex", json!({ "index": 2 })),
        ("space.next", json!({})),
        ("space.prev", json!({})),
        ("tab.moveToSpace", json!({ "space": 2 })),
    ] {
        for call in [Call::ui(), Call::script()] {
            assert_eq!(
                code(w.exec(id, params.clone(), call))?,
                ErrorCode::Unavailable,
                "{id}"
            );
        }
    }
    assert_eq!(w.state().spaces.list().len(), 3);
    Ok(())
}

// ---- guards: a command acts on the current space's tabs ------------------------------------------

#[test]
fn the_number_keys_next_and_prev_stay_in_the_current_space() -> Res<()> {
    let mut w = W::standard()?;
    for n in 1..=9u8 {
        w.ui("tab.selectIndex", json!({ "index": n }))?;
        let host = w.selected().ok_or("nothing selected")?;
        assert!(w.here().contains(&host), "{n}: {host}");
        assert!(["pin1.test", "a.test"].contains(&host.as_str()), "{host}");
    }
    for _ in 0..4 {
        w.ui("tab.selectNext", json!({}))?;
        assert!(["pin1.test", "a.test"].contains(&w.selected().ok_or("none")?.as_str()));
        w.ui("tab.selectPrev", json!({}))?;
        assert!(["pin1.test", "a.test"].contains(&w.selected().ok_or("none")?.as_str()));
    }
    assert_eq!(
        w.parked(2),
        ["pin2.test", "b1.test", "b2.test"],
        "nothing happened there"
    );
    Ok(())
}

#[test]
fn a_tab_of_another_space_cannot_be_named_by_a_command_that_acts_on_tabs() -> Res<()> {
    let mut w = W::standard()?;
    let parked = w.id("b1.test")?;
    for (id, params) in [
        ("tab.select", json!({ "id": parked })),
        ("tab.close", json!({ "id": parked })),
        ("tab.move", json!({ "id": parked, "to": 0 })),
        ("tab.pin", json!({ "id": parked, "pinned": true })),
        (
            "tab.navigate",
            json!({ "id": parked, "url": "https://x.test/" }),
        ),
    ] {
        assert_eq!(code(w.ui(id, params))?, ErrorCode::NotFound, "{id}");
    }
    assert_eq!(w.parked(2), ["pin2.test", "b1.test", "b2.test"]);
    Ok(())
}

#[test]
fn move_and_close_others_never_touch_another_space() -> Res<()> {
    let mut w = W::standard()?;
    let a = w.id("a.test")?;
    w.ui("tab.new", json!({ "url": "https://c.test/" }))?;
    w.ui("tab.move", json!({ "id": a, "to": 99 }))?;
    assert_eq!(w.here(), ["pin1.test", "c.test", "a.test"]);
    let closed = w.ui("tab.closeOthers", json!({}))?;
    assert_eq!(
        closed["closed"], 1,
        "the other tab of this space: the pin stays"
    );
    assert_eq!(w.here(), ["pin1.test", "c.test"]);
    assert_eq!(
        w.parked(2),
        ["pin2.test", "b1.test", "b2.test"],
        "space 2 is as it was"
    );
    Ok(())
}

#[test]
fn reopen_brings_back_only_the_current_spaces_closed_tabs() -> Res<()> {
    let mut w = W::standard()?;
    w.ui("space.enter", json!({ "space": 2 }))?;
    w.ui("tab.close", json!({ "id": w.id("b1.test")? }))?;
    w.ui("space.enter", json!({ "space": 1 }))?;
    assert_eq!(
        code(w.ui("tab.reopen", json!({})))?,
        ErrorCode::Unavailable,
        "space 1 closed nothing"
    );
    w.ui("tab.close", json!({ "id": w.id("a.test")? }))?;
    let reopened = w.ui("tab.reopen", json!({}))?;
    assert!(reopened["id"].is_u64());
    assert_eq!(w.selected().as_deref(), Some("a.test"));
    assert_eq!(code(w.ui("tab.reopen", json!({})))?, ErrorCode::Unavailable);
    // Space 2's own list is still there for space 2.
    w.ui("space.enter", json!({ "space": 2 }))?;
    w.ui("tab.reopen", json!({}))?;
    assert_eq!(w.selected().as_deref(), Some("b1.test"));
    Ok(())
}

#[test]
fn the_probe_lists_the_current_spaces_tabs_only() -> Res<()> {
    let mut w = W::with(true, true, 3)?;
    w.restore(session(
        1,
        &[("a.test", false)],
        Some(0),
        vec![(2, vec![("b.test", false)], Some(0))],
    ))?;
    let probe = w.script("window.probe", json!({}))?;
    let urls: Vec<String> = probe["tabs"]
        .as_array()
        .ok_or("no tabs")?
        .iter()
        .filter_map(|t| t["url"].as_str().map(str::to_owned))
        .collect();
    assert_eq!(urls, ["https://a.test/"]);
    w.ui("space.enter", json!({ "space": 2 }))?;
    let probe = w.script("window.probe", json!({}))?;
    let urls: Vec<String> = probe["tabs"]
        .as_array()
        .ok_or("no tabs")?
        .iter()
        .filter_map(|t| t["url"].as_str().map(str::to_owned))
        .collect();
    assert_eq!(urls, ["https://b.test/"]);
    Ok(())
}

#[test]
fn a_script_on_a_real_world_never_sees_a_private_tab_in_any_space() -> Res<()> {
    let mut w = W::standard()?;
    // The person opens a private tab in space 2 and leaves it the remembered tab there.
    w.ui("space.enter", json!({ "space": 2 }))?;
    let private = w.ui("tab.newPrivate", json!({}))?;
    let private = TabId(private["id"].as_u64().ok_or("no id")?);
    w.ui("space.enter", json!({ "space": 1 }))?;
    // A script enters space 2: the answer does not name the private tab it lands on.
    let answer = w.script("space.enter", json!({ "space": 2 }))?;
    assert_eq!(answer["changed"], true);
    assert!(answer["selected"].is_null(), "{answer}");
    assert_eq!(
        w.state().strip.selected,
        Some(private),
        "the window shows it"
    );
    let probe = w.script("window.probe", json!({}))?;
    assert!(probe["selected"].is_null());
    assert!(!probe.to_string().contains(&format!("\"id\":{}", private.0)));
    // It cannot be moved by id either: it is not there for a script.
    assert_eq!(
        code(w.script("tab.moveToSpace", json!({ "tab": private, "space": 1 })))?,
        ErrorCode::NotFound
    );
    Ok(())
}

// ---- events about a tab in a parked space --------------------------------------------------------

#[test]
fn a_title_a_load_and_a_crash_of_a_parked_page_reach_that_tab() -> Res<()> {
    let mut w = W::standard()?;
    w.ui("space.enter", json!({ "space": 2 }))?;
    // The page of tab `a.test` (space 1, parked, with a view) reports.
    let a = w.id("a.test")?;
    w.web_event(WebEvent::Title {
        tab: a,
        title: "A new title".to_owned(),
    })?;
    assert_eq!(w.tab("a.test")?.title, "A new title");
    assert_eq!(
        w.state()
            .strip
            .selected_tab()
            .map(|t| t.title.clone())
            .as_deref(),
        Some("b2.test")
    );
    // It loads a page of its own (a redirect) and finishes.
    let url = emblem_primitives::SiteUrl::parse("https://a.test/next")?;
    w.web_event(WebEvent::Committed { tab: a, url })?;
    assert!(w.tab("a.test")?.loading);
    w.web_event(WebEvent::LoadFinished { tab: a })?;
    assert!(!w.tab("a.test")?.loading);
    // The session on disk follows: the parked tab's address and title are in it.
    let doc = w.last_session()?;
    let parked = doc
        .spaces
        .iter()
        .find(|s| s.id == SpaceId::FIRST)
        .ok_or("no space 1")?;
    assert!(parked.tabs.iter().any(|t| t.title == "A new title"));
    // A crash of a page that is not on screen: no automatic reload, the tab rests as crashed.
    w.web_event(WebEvent::ContentCrashed { tab: a })?;
    assert!(matches!(w.life("a.test")?, Life::Crashed { .. }));
    assert!(!w.web.live().contains(&a));
    assert_eq!(
        w.life("b2.test")?,
        Life::Active,
        "the tab on screen is not the one that changed"
    );
    Ok(())
}

#[test]
fn a_pop_up_closed_by_its_page_in_a_parked_space_leaves_its_neighbour_for_the_sleeper() -> Res<()> {
    // A sign-in pop-up of `a.test` (space 1) is selected; the person goes to space 2 while it waits;
    // its page then calls `window.close()`. The tab the strip remembers next is `a.test`: it must be
    // an ordinary background tab of a parked strip (`views_agree` fails on an `Active` one there),
    // and the timer and the memory pressure must be able to put it to sleep.
    let mut w = W::standard()?;
    let a = w.id("a.test")?;
    let surface = emblem_primitives::SurfaceId(900);
    w.web.open_pending(surface);
    w.web_event(WebEvent::Opened {
        opener: a,
        surface: Some(surface),
        url: Some(emblem_primitives::SiteUrl::parse("https://login.test/")?),
        gesture: true,
        background: false,
    })?;
    let pop = w.id("login.test")?;
    assert_eq!(w.selected().as_deref(), Some("login.test"));
    w.ui("space.enter", json!({ "space": 2 }))?;
    assert_eq!(w.life("login.test")?, Life::Background);

    w.web_event(WebEvent::CloseRequested { tab: pop })?;
    assert_eq!(w.parked(1), ["pin1.test", "a.test"], "the pop-up is gone");
    assert_eq!(
        w.life("a.test")?,
        Life::Background,
        "the remembered tab of a parked strip is not on screen"
    );
    assert_eq!(
        w.state().parked.get(&sid(1)).and_then(|s| s.selected),
        Some(a),
        "and it is the one that is remembered"
    );
    assert!(!w.web.live().contains(&pop), "the pop-up's view went");

    // The sleeper reaches it, by the timer and by memory pressure.
    w.clock.advance(15 * MIN);
    let slept = w.internal("tabs.tick", json!({}))?;
    let slept: Vec<u64> = serde_json::from_value(slept["slept"].clone())?;
    assert!(slept.contains(&a.0), "the timer sleeps it: {slept:?}");
    assert_eq!(w.life("a.test")?, Life::Sleeping);
    assert!(!w.web.live().contains(&a), "no live view is left behind");
    Ok(())
}

/// #183: a page of a space that is not on screen opens its tab beside itself, in that space, and
/// nothing on screen changes.
#[test]
fn a_page_in_a_parked_space_opens_its_tab_beside_it() -> Res<()> {
    let ask = |opener, surface, to: &str, gesture| -> Res<WebEvent> {
        Ok(WebEvent::Opened {
            opener,
            surface,
            url: Some(emblem_primitives::SiteUrl::parse(to)?),
            gesture,
            background: false,
        })
    };
    let mut w = W::standard()?;
    let a = w.id("a.test")?;
    w.ui("space.enter", json!({ "space": 2 }))?;
    let (here, shown, there) = (w.here(), w.selected(), w.parked(1));
    let remembered = |w: &W| w.state().parked.get(&sid(1)).and_then(|s| s.selected);
    let kept = remembered(&w);

    // `window.open` after a press: the page's pending view is adopted, not thrown away.
    let surface = emblem_primitives::SurfaceId(902);
    w.web.open_pending(surface);
    w.web_event(ask(a, Some(surface), "https://login.test/", true)?)?;
    let pop = w.id("login.test")?;
    assert_eq!(w.web.adopted, [(pop, surface)]);
    assert!(w.web.rejected.is_empty());
    let beside = |w: &W, host: &str| {
        let strip = w.parked(1);
        let at = strip.iter().position(|h| h == "a.test")?;
        (strip.get(at + 1)? == host).then_some(strip.len())
    };
    assert_eq!(beside(&w, "login.test"), Some(there.len() + 1));
    assert_eq!(w.life("login.test")?, Life::Background);

    // No pending view (a new one is made), on the store of the page's own space.
    w.web_event(ask(a, None, "https://linked.test/", true)?)?;
    assert_eq!(beside(&w, "linked.test"), Some(there.len() + 2));
    assert!(
        w.created_with()
            .contains(&("linked.test".to_owned(), StoreKey::World))
    );

    // Its site is zoomed: the new page shows at that level from the start, off screen too.
    w.ui("space.enter", json!({ "space": 1 }))?;
    w.ui("page.zoom", json!({ "step": "in" }))?;
    w.ui("space.enter", json!({ "space": 2 }))?;
    w.web_event(ask(a, None, "https://a.test/more", true)?)?;
    let more = w
        .state()
        .tabs_everywhere()
        .find(|t| {
            t.url
                .as_ref()
                .is_some_and(|u| u.as_str().ends_with("/more"))
        })
        .ok_or("no tab on /more")?
        .id;
    assert_eq!(w.state().zoom.of_tab(more), 1100);
    w.web_event(WebEvent::CloseRequested { tab: more })?;

    // Nobody asked for this one: listed on the page, and no tab.
    let surface = emblem_primitives::SurfaceId(903);
    w.web.open_pending(surface);
    w.web_event(ask(a, Some(surface), "https://ad.test/", false)?)?;
    assert_eq!(w.web.rejected, [surface]);
    assert_eq!(w.tab("a.test")?.blocked.len(), 1);
    assert_eq!(w.parked(1).len(), there.len() + 2);

    // The space on screen, its selection and what the other one remembers are as they were.
    assert_eq!((w.here(), w.selected()), (here, shown));
    assert_eq!(remembered(&w), kept);
    Ok(())
}

/// #183: the tab is as private, and as signed out, as the page that opened it, and a pending view that
/// went away is made again off screen too.
#[test]
fn a_tab_opened_from_a_parked_space_keeps_its_store_and_its_privacy() -> Res<()> {
    let ask = |opener, surface, to: &str| -> Res<WebEvent> {
        Ok(WebEvent::Opened {
            opener,
            surface,
            url: Some(emblem_primitives::SiteUrl::parse(to)?),
            gesture: true,
            background: false,
        })
    };
    let mut w = W::standard()?;
    // Space 3 is signed out: it has a store of its own.
    w.ui("space.enter", json!({ "space": 3 }))?;
    w.ui("tab.new", json!({ "url": "https://out.test/" }))?;
    w.ui(
        "tab.new",
        json!({ "url": "https://secret.test/", "private": true }),
    )?;
    let (out, secret) = (w.id("out.test")?, w.id("secret.test")?);
    w.ui("space.enter", json!({ "space": 1 }))?;

    // The view it asked for is gone: one is made, on the store of space 3 and not of space 1.
    w.web.refuse = Some(|e| matches!(e, Effect::AdoptView { .. }));
    let sent = w.engine.on_web_event(
        ask(
            out,
            Some(emblem_primitives::SurfaceId(904)),
            "https://out2.test/",
        )?,
        &mut w.web,
        &mut w.host,
    );
    sent?;
    w.web.refuse = None;
    assert!(w.tab("out2.test")?.life.has_view());
    assert_eq!(
        w.created_with().last(),
        Some(&(
            "out2.test".to_owned(),
            StoreKey::Space(ProfileId::personal(), sid(3))
        ))
    );

    w.web_event(ask(secret, None, "https://secret2.test/")?)?;
    assert!(w.tab("secret2.test")?.private);
    assert_eq!(
        w.parked(3),
        [
            "blank",
            "out.test",
            "out2.test",
            "secret.test",
            "secret2.test"
        ]
    );
    let saved = serde_json::to_string(&w.last_session()?)?;
    assert!(saved.contains("out2.test"), "the new tab is saved");
    assert!(!saved.contains("secret"), "a private one never is");
    Ok(())
}

#[test]
fn the_pressure_sleeper_reaches_the_neighbour_of_a_tab_closed_in_a_parked_space() -> Res<()> {
    let mut w = W::standard()?;
    let a = w.id("a.test")?;
    let surface = emblem_primitives::SurfaceId(901);
    w.web.open_pending(surface);
    w.web_event(WebEvent::Opened {
        opener: a,
        surface: Some(surface),
        url: Some(emblem_primitives::SiteUrl::parse("https://login.test/")?),
        gesture: true,
        background: false,
    })?;
    let pop = w.id("login.test")?;
    w.ui("space.enter", json!({ "space": 2 }))?;
    w.web_event(WebEvent::CloseRequested { tab: pop })?;
    w.internal("tabs.memoryPressure", json!({ "level": "critical" }))?;
    assert_eq!(w.life("a.test")?, Life::Sleeping);
    assert!(!w.web.live().contains(&a));
    assert_eq!(w.life("b2.test")?, Life::Active, "the shown tab stays");
    Ok(())
}

#[test]
fn a_download_a_parked_tab_starts_is_listed_as_the_person_s_not_a_private_one() -> Res<()> {
    let mut w = W::standard()?;
    w.ui("space.enter", json!({ "space": 2 }))?;
    let a = w.id("a.test")?;
    w.web_event(WebEvent::DownloadStarted {
        tab: a,
        id: DownloadId(1),
        url: None,
        name: "report.pdf".to_owned(),
        path: "/tmp/report.pdf".to_owned(),
        no_pause: false,
    })?;
    let entry = w
        .state()
        .downloads
        .entries
        .get(&DownloadId(1))
        .ok_or("no download")?;
    assert!(!entry.private, "a parked tab is a normal tab");
    assert!(
        w.host
            .persisted
            .iter()
            .any(|r| matches!(r, Record::Download { id, .. } if *id == DownloadId(1))),
        "and its row is written"
    );
    Ok(())
}

#[test]
fn a_page_in_a_parked_space_can_get_its_icon() -> Res<()> {
    let mut w = W::standard()?;
    w.ui("space.enter", json!({ "space": 2 }))?;
    let a = w.id("a.test")?;
    let page = emblem_primitives::SiteUrl::parse("https://a.test/")?;
    w.web_event(WebEvent::IconLinks {
        tab: a,
        page,
        links: Vec::new(),
    })?;
    assert!(
        w.web
            .applied
            .iter()
            .any(|e| matches!(e, Effect::FetchIcon { .. })),
        "the report of a parked tab is heard"
    );
    Ok(())
}

#[test]
fn rapid_switching_keeps_every_view_true() -> Res<()> {
    // Entering and leaving fast while the pages go on talking: each round every page that has a view
    // gets a title and a navigation (some still loading when the person leaves), a page opens a
    // pop-up that its own page closes after the person has gone to another space, and a
    // report arrives for a tab that was just parked. Each step checks the views of every space.
    let mut w = W::standard()?;
    let mut surface = 900;
    for round in 0..12_u64 {
        // Every page with a view reports: the title, then a navigation that finishes in the even
        // rounds and is still going when the space changes in the odd ones.
        let live = w.web.live();
        for tab in &live {
            w.web_event(WebEvent::Title {
                tab: *tab,
                title: format!("round {round}"),
            })?;
            w.web_event(WebEvent::Committed {
                tab: *tab,
                url: emblem_primitives::SiteUrl::parse(&format!("https://r{round}.test/"))?,
            })?;
            if round % 2 == 0 {
                w.web_event(WebEvent::LoadFinished { tab: *tab })?;
            }
        }
        // A pop-up of the tab on screen, selected at once.
        let shown = w.state().strip.selected;
        let opener = shown.filter(|id| w.web.live().contains(id));
        let mut popup = None;
        if round % 3 == 0
            && let Some(opener) = opener
        {
            surface += 1;
            w.web.open_pending(emblem_primitives::SurfaceId(surface));
            w.web_event(WebEvent::Opened {
                opener,
                surface: Some(emblem_primitives::SurfaceId(surface)),
                url: Some(emblem_primitives::SiteUrl::parse("https://pop.test/")?),
                gesture: true,
                background: false,
            })?;
            popup = w.state().strip.selected;
        }
        let left = w.state().strip.selected;
        w.ui("space.next", json!({}))?;
        w.clock.advance(100);
        // The page of the tab just left (now parked) reports late, and finishes its load. The tab
        // on screen keeps its own title through it.
        let on_screen = w.state().strip.selected_tab().map(|t| t.title.clone());
        if let Some(left) = left.filter(|id| w.web.live().contains(id)) {
            w.web_event(WebEvent::Title {
                tab: left,
                title: format!("late {round}"),
            })?;
            w.web_event(WebEvent::LoadFinished { tab: left })?;
            assert_eq!(
                w.state()
                    .tabs_everywhere()
                    .find(|t| t.id == left)
                    .map(|t| t.title.clone())
                    .as_deref(),
                Some(format!("late {round}").as_str()),
                "the title of a parked tab reaches that tab"
            );
        }
        assert_eq!(
            w.state().strip.selected_tab().map(|t| t.title.clone()),
            on_screen,
            "a report for a parked tab did not land on the one on screen"
        );
        // The pop-up closes itself from the strip it is parked in.
        if let Some(pop) = popup.filter(|id| Some(*id) != w.state().strip.selected) {
            w.web_event(WebEvent::CloseRequested { tab: pop })?;
            assert!(
                w.state().tabs_everywhere().all(|t| t.id != pop),
                "the pop-up is gone from every space"
            );
        }
    }
    assert_eq!(w.current(), sid(1), "twelve steps round three spaces");
    // No tab is in two places (checked after every step either).
    let ids: Vec<TabId> = w.state().tabs_everywhere().map(|t| t.id).collect();
    let unique: BTreeSet<TabId> = ids.iter().copied().collect();
    assert_eq!(ids.len(), unique.len());
    // The pages finish what they were loading; then the timer sleeps every parked page, whatever the
    // pages did in between.
    for tab in w.web.live() {
        w.web_event(WebEvent::LoadFinished { tab })?;
    }
    w.clock.advance(15 * MIN);
    w.internal("tabs.tick", json!({}))?;
    let st = w.state();
    for (space, strip) in &st.parked {
        assert!(
            strip.tabs.iter().all(|t| !t.life.has_view()),
            "space {space}: a parked tab is awake after the tick"
        );
    }
    Ok(())
}

// ---- the flag turned off while in a later space (P5 W3) --------------------------------------------

#[test]
fn turning_the_flag_off_in_a_later_space_enters_the_first_and_keeps_the_others_parked() -> Res<()> {
    let mut w = W::standard()?;
    w.ui("space.enter", json!({ "space": 2 }))?;
    assert_eq!(w.current(), sid(2));

    w.ui(
        "settings.set",
        json!({ "key": "flags.spaces", "value": false }),
    )?;

    // The person is in the first space, with its tabs and its remembered tab on screen; the other
    // space is parked with its own, and no page of it is awake (R1 is checked after every call).
    assert_eq!(w.current(), SpaceId::FIRST);
    assert_eq!(w.here(), ["pin1.test", "a.test"]);
    assert_eq!(w.selected().as_deref(), Some("a.test"));
    assert_eq!(w.parked(2), ["pin2.test", "b1.test", "b2.test"]);
    assert!(!w.state().settings.flags.spaces);
    // What is written has the first space as the one shown and the other still there, whole.
    assert_eq!(w.last_spaces()?.current, SpaceId::FIRST);
    let doc = w.last_session()?;
    assert_eq!(doc.current_space, SpaceId::FIRST);
    assert_eq!(doc.spaces.len(), 1);
    assert_eq!(doc.spaces[0].id, sid(2));
    assert_eq!(doc.spaces[0].tabs.len(), 3);
    Ok(())
}

#[test]
fn turning_the_flag_on_again_does_not_move_the_person() -> Res<()> {
    let mut w = W::standard()?;
    w.ui("space.enter", json!({ "space": 2 }))?;
    w.ui(
        "settings.set",
        json!({ "key": "flags.spaces", "value": false }),
    )?;
    w.ui("tab.new", json!({ "url": "https://while-off.test/" }))?;
    let before_events = w.host.persisted.len();

    w.ui(
        "settings.set",
        json!({ "key": "flags.spaces", "value": true }),
    )?;

    assert_eq!(w.current(), SpaceId::FIRST, "still where they were");
    assert_eq!(w.here(), ["pin1.test", "a.test", "while-off.test"]);
    assert_eq!(w.parked(2), ["pin2.test", "b1.test", "b2.test"]);
    // Nothing but the settings was written for the flip: no space was entered.
    assert!(
        w.host.persisted[before_events..]
            .iter()
            .all(|r| matches!(r, Record::Settings(_))),
        "{:?}",
        &w.host.persisted[before_events..]
    );
    // And the other space is reachable again.
    w.ui("space.enter", json!({ "space": 2 }))?;
    assert_eq!(w.here(), ["pin2.test", "b1.test", "b2.test"]);
    Ok(())
}

#[test]
fn turning_the_flag_off_in_the_first_space_changes_no_space() -> Res<()> {
    let mut w = W::standard()?;
    let before = w.host.persisted.len();
    w.ui(
        "settings.set",
        json!({ "key": "flags.spaces", "value": false }),
    )?;
    assert_eq!(w.current(), SpaceId::FIRST);
    assert_eq!(w.here(), ["pin1.test", "a.test"]);
    assert_eq!(w.parked(2), ["pin2.test", "b1.test", "b2.test"]);
    assert!(
        w.host.persisted[before..]
            .iter()
            .all(|r| matches!(r, Record::Settings(_))),
        "only the settings were written"
    );
    Ok(())
}

// ---- ids are never reused (P5 W3) ------------------------------------------------------------------

#[test]
fn the_id_of_a_deleted_space_is_not_given_to_the_next_new_one() -> Res<()> {
    let mut w = W::standard()?;
    // Space 4 is signed out of everything (its own WebKit store), then deleted.
    let made = w.ui("space.new", json!({ "sharesSignIns": false }))?;
    assert_eq!(made["space"], 4);
    let first_store = StoreKey::Space(ProfileId::personal(), sid(4));
    // Its blank tab has no view; its first page is on the space's store.
    w.ui("tab.navigate", json!({ "url": "https://four.test/" }))?;
    assert_eq!(w.created_with().last().map(|c| &c.1), Some(&first_store));
    w.ui("space.delete", json!({}))?;
    assert_eq!(w.state().spaces.list().len(), 3);

    let made = w.ui("space.new", json!({ "sharesSignIns": false }))?;
    assert_eq!(made["space"], 5, "4 is not made again");
    let second_store = StoreKey::Space(ProfileId::personal(), sid(5));
    assert_ne!(first_store, second_store);
    w.ui("tab.navigate", json!({ "url": "https://five.test/" }))?;
    assert_eq!(w.created_with().last().map(|c| &c.1), Some(&second_store));
    // The mark is what was written, so a restart keeps it.
    assert_eq!(w.last_spaces()?.next, 6);
    Ok(())
}

#[test]
fn a_new_space_takes_the_stored_mark_when_it_is_higher_than_the_list_needs() -> Res<()> {
    let mut w = W::new(true)?;
    let list = w.state().spaces.list().to_vec();
    w.engine = Engine::new(
        Registry::build(cmds::all())?,
        BrowserState {
            settings: w.state().settings.clone(),
            // The file says spaces up to 8 existed once and were deleted.
            spaces: Spaces::from_parts(list, SpaceId::FIRST).with_next(9),
            ..BrowserState::default()
        },
        w.clock.clone(),
    );
    w.restore(session(1, &[("a.test", false)], Some(0), vec![]))?;
    let made = w.ui("space.new", json!({}))?;
    assert_eq!(made["space"], 9);
    Ok(())
}

// ---- the four tests staged by S1 (P5 W3) -----------------------------------------------------------

#[test]
fn deleting_the_current_space_and_restoring_the_saved_session_opens_the_first_space() -> Res<()> {
    // Review Focus 1: delete the current space, then restore what was saved.
    let mut w = W::standard()?;
    w.ui("space.enter", json!({ "space": 2 }))?;
    w.ui("space.delete", json!({}))?;
    let saved = serde_json::to_value(w.last_session()?)?;
    let list = w.last_spaces()?;
    assert_eq!(list.list.len(), 2, "the list on disk has no space 2");
    // A new run: the list from the file, the session from the file.
    let mut next = W::new(true)?;
    next.engine = Engine::new(
        Registry::build(cmds::all())?,
        BrowserState {
            settings: next.state().settings.clone(),
            spaces: Spaces::from_parts(list.list, list.current),
            ..BrowserState::default()
        },
        next.clock.clone(),
    );
    next.restore(saved)?;
    assert_eq!(next.current(), SpaceId::FIRST);
    assert_eq!(next.here(), ["pin1.test", "a.test"]);
    assert!(
        next.state().parked.is_empty(),
        "nothing of the deleted space came back"
    );
    assert_eq!(next.web.created.len(), 1);
    Ok(())
}

#[test]
fn a_new_tab_in_a_signed_out_space_is_on_that_spaces_store() -> Res<()> {
    let mut w = W::standard()?;
    w.ui("space.enter", json!({ "space": 3 }))?;
    w.ui("tab.new", json!({ "url": "https://play.test/" }))?;
    assert_eq!(
        w.created_with().last(),
        Some(&(
            "play.test".to_owned(),
            StoreKey::Space(ProfileId::personal(), sid(3))
        ))
    );
    // A private tab there is never given the space's store (its view is made at its first page).
    let private = w.ui("tab.newPrivate", json!({}))?;
    let private = TabId(private["id"].as_u64().ok_or("no id")?);
    w.ui("tab.navigate", json!({ "url": "https://secret.test/" }))?;
    let made = w.web.applied.iter().rev().find_map(|e| match e {
        Effect::CreateView {
            tab,
            store,
            private: true,
            ..
        } if *tab == private => Some(store.clone()),
        _ => None,
    });
    assert_eq!(
        made,
        Some(StoreKey::World),
        "ignored by the web engine for a private tab"
    );
    Ok(())
}

#[test]
fn the_list_of_spaces_is_written_before_the_session_it_goes_with() -> Res<()> {
    let mut w = W::standard()?;
    w.host.persisted.clear();
    w.ui("space.enter", json!({ "space": 2 }))?;
    // The record before the list is the session of the arrangement that is left (the tab on screen
    // was stamped), the one right after it is the session that goes with the new list: a reader of
    // the file never sees a session newer than the list. (Later records, the tab shown, are sessions
    // too, so the last of each says nothing about the order inside the one event.)
    let at = w
        .host
        .persisted
        .iter()
        .position(|r| matches!(r, Record::Spaces(_)))
        .ok_or("no list")?;
    let space_of = |i: usize| -> Option<SpaceId> {
        match w.host.persisted.get(i)? {
            Record::Session(doc) => Some(doc.current_space),
            _ => None,
        }
    };
    assert_eq!(
        space_of(at.checked_sub(1).ok_or("nothing before")?),
        Some(sid(1))
    );
    assert_eq!(space_of(at + 1), Some(sid(2)));
    assert_eq!(w.last_spaces()?.current, sid(2));
    Ok(())
}

#[test]
fn switching_space_with_float_on_leave_on_is_quiet() -> Res<()> {
    let mut w = W::new(true)?;
    w.engine = Engine::new(
        Registry::build(cmds::all())?,
        BrowserState {
            settings: Settings {
                flags: Flags {
                    spaces: true,
                    float_on_leave: true,
                    ..Flags::default()
                },
                ..Settings::default()
            },
            spaces: w.state().spaces.clone(),
            ..BrowserState::default()
        },
        w.clock.clone(),
    );
    w.restore(session(
        1,
        &[("a.test", false)],
        Some(0),
        vec![(2, vec![("b.test", false)], Some(0))],
    ))?;
    w.ui("space.enter", json!({ "space": 2 }))?;
    // The page left is in a parked strip now: nothing is asked of it, and nothing fails.
    assert!(
        !w.web
            .applied
            .iter()
            .any(|e| matches!(e, Effect::PictureInPicture { .. }))
    );
    Ok(())
}

// ---- 500 tabs over five spaces (Review Focus 5, P5 W3) --------------------------------------------

/// How many views the web engine was asked to make so far (a new page, a restored one, a reader).
fn views_made(w: &W) -> usize {
    w.web
        .applied
        .iter()
        .filter(|e| {
            matches!(
                e,
                Effect::CreateView { .. }
                    | Effect::RestoreView { .. }
                    | Effect::CreateReaderView { .. }
                    | Effect::AdoptView { .. }
            )
        })
        .count()
}

/// The hosts of `strip` all start with `s<space>t`: a tab of the five-space session below.
fn all_of_space(strip: &emblem_domain::Strip, space: u64) -> bool {
    strip.tabs.iter().all(|t| {
        t.host()
            .is_some_and(|h| h.starts_with(&format!("s{space}t")))
    })
}

#[test]
fn five_hundred_tabs_over_five_spaces_make_one_view_and_every_command_stays_in_its_space() -> Res<()>
{
    let mut w = W::with(true, false, 5)?;
    let tabs_of = |space: u64| -> Value {
        Value::Array(
            (0..100)
                .map(|i| {
                    let host = format!("s{space}t{i}.test");
                    json!({ "url": format!("https://{host}/"), "title": host, "pinned": i < 3 })
                })
                .collect(),
        )
    };
    // Spaces 2 and 5 remember a pin, so entering them wakes a pin that must go to sleep again.
    let others: Vec<Value> = [(1u64, 10), (2, 1), (4, 10), (5, 2)]
        .iter()
        .map(|(s, selected)| json!({ "id": s, "tabs": tabs_of(*s), "selected": selected }))
        .collect();
    w.restore(json!({
        "version": 1,
        "tabs": tabs_of(3),
        "selected": 10,
        "current_space": 3,
        "spaces": others,
    }))?;
    assert_eq!(w.state().tabs_everywhere().count(), 500);
    assert_eq!(views_made(&w), 1, "R1: one view for 500 tabs");
    assert_eq!(w.web.live().len(), 1);

    // Switching makes at most one view each time, whether by number, next or previous.
    let mut order = vec![1, 2, 3, 4, 5, 4, 3, 2, 1, 5];
    order.extend([3, 3]);
    for n in order {
        let before = views_made(&w);
        let answer = w.ui("space.enterIndex", json!({ "index": n }))?;
        assert_eq!(answer["space"], n);
        assert!(views_made(&w) - before <= 1, "entering space {n}");
        assert_eq!(
            w.state().tabs_everywhere().count(),
            500,
            "no tab was made or lost"
        );
    }
    for _ in 0..5 {
        for command in ["space.next", "space.prev", "space.next"] {
            let before = views_made(&w);
            w.ui(command, json!({}))?;
            assert!(views_made(&w) - before <= 1, "{command}");
        }
    }
    // After the tour, one page for each space's remembered tab at most, and no pin of a space that
    // is not shown has a page (they went to sleep when the space was left).
    assert!(w.web.live().len() <= 5, "{} pages", w.web.live().len());
    for (space, strip) in &w.state().parked {
        for pin in strip.tabs.iter().filter(|t| t.pinned) {
            assert!(!pin.life.has_view(), "a pin of space {space} has a page");
        }
    }

    // The number keys, next and previous tab, closing, closing the others and reopening act on the
    // space that is shown: the other four keep their 100 tabs and their selection.
    w.ui("space.enter", json!({ "space": 3 }))?;
    let snapshot_of_parked = |w: &W| -> Vec<(SpaceId, usize, Option<TabId>)> {
        w.state()
            .parked
            .iter()
            .map(|(id, s)| (*id, s.tabs.len(), s.selected))
            .collect()
    };
    let parked_before = snapshot_of_parked(&w);
    assert_eq!(parked_before.len(), 4);
    assert!(parked_before.iter().all(|(_, n, _)| *n == 100));
    for n in 1..=9u8 {
        let before = views_made(&w);
        w.ui("tab.selectIndex", json!({ "index": n }))?;
        assert!(views_made(&w) - before <= 1);
        let shown = w.state().strip.selected.ok_or("nothing selected")?;
        assert!(
            w.state().strip.get(shown).is_some(),
            "⌘{n} stays in the space"
        );
    }
    w.ui("tab.selectNext", json!({}))?;
    w.ui("tab.selectPrev", json!({}))?;
    // A tab that is not a pin, then ⌘W on it.
    let victim = w.id("s3t50.test")?;
    w.ui("tab.select", json!({ "id": victim }))?;
    w.ui("tab.close", json!({}))?;
    assert_eq!(w.state().strip.tabs.len(), 99);
    assert_eq!(snapshot_of_parked(&w), parked_before);

    // Close Other Tabs: the three pins stay, the shown tab stays, 95 tabs go.
    let keep = w.id("s3t60.test")?;
    w.ui("tab.select", json!({ "id": keep }))?;
    let closed = w.ui("tab.closeOthers", json!({}))?;
    assert_eq!(closed["closed"], 95);
    assert_eq!(w.state().strip.tabs.len(), 4);
    assert!(all_of_space(&w.state().strip, 3));
    assert_eq!(snapshot_of_parked(&w), parked_before);
    assert_eq!(w.state().tabs_everywhere().count(), 404);

    // Reopen Closed Tab in another space brings back nothing of this one's: that space has none.
    w.ui("space.enter", json!({ "space": 4 }))?;
    assert_eq!(code(w.ui("tab.reopen", json!({})))?, ErrorCode::Unavailable);
    assert_eq!(w.state().tabs_everywhere().count(), 404);
    // In the space the tabs were closed in, it brings back one of its own.
    w.ui("space.enter", json!({ "space": 3 }))?;
    w.ui("tab.reopen", json!({}))?;
    assert_eq!(w.state().strip.tabs.len(), 5);
    assert!(all_of_space(&w.state().strip, 3));
    assert_eq!(w.state().tabs_everywhere().count(), 405);

    // The timer walks every strip: fifteen minutes on, only the shown page is awake.
    w.clock.advance(16 * MIN);
    w.internal("tabs.tick", json!({}))?;
    assert_eq!(w.web.live().len(), 1, "only the shown tab is awake");
    assert_eq!(
        w.state().strip.selected_tab().map(|t| t.life),
        Some(Life::Active)
    );
    Ok(())
}

// ---- accent colours (P6 C) -------------------------------------------------------------------------

fn accents(w: &W) -> Vec<u8> {
    w.state().spaces.list().iter().map(|s| s.accent).collect()
}

#[test]
fn a_new_space_takes_the_first_colour_no_space_has_and_one_can_be_chosen() -> Res<()> {
    // The three spaces of `standard` are all neutral (0), so the first free colour is 1.
    let mut w = W::standard()?;
    assert_eq!(accents(&w), [0, 0, 0]);
    w.ui("space.new", json!({}))?; // space 4
    w.ui("space.new", json!({ "accent": 6 }))?; // space 5
    w.ui("space.new", json!({}))?; // space 6: 0, 1 and 6 are in use
    w.ui("space.new", json!({ "accent": 0 }))?; // space 7: the neutral look on purpose
    assert_eq!(accents(&w), [0, 0, 0, 1, 6, 2, 0]);
    // It is written with the list, and the list is what the next launch reads.
    let doc = w.last_spaces()?;
    let written: Vec<u8> = doc.list.iter().map(|s| s.accent).collect();
    assert_eq!(written, [0, 0, 0, 1, 6, 2, 0]);
    // A deleted space's colour is free again.
    w.ui("space.delete", json!({ "space": 4 }))?;
    w.ui("space.new", json!({}))?;
    assert_eq!(accents(&w), [0, 0, 0, 6, 2, 0, 1]);
    Ok(())
}

#[test]
fn a_colour_that_is_none_is_refused_with_the_rule_and_makes_nothing() -> Res<()> {
    let mut w = W::standard()?;
    for bad in [
        json!({ "accent": 8 }),
        json!({ "accent": 300 }),
        json!({ "accent": -1 }),
        json!({ "accent": "red" }),
        json!({ "accent": 1.5 }),
        json!({ "accent": null, "colour": 1 }),
    ] {
        let err = w
            .ui("space.new", bad.clone())
            .err()
            .ok_or_else(|| format!("{bad} was accepted"))?;
        assert_eq!(err.code, ErrorCode::BadParams, "{bad}");
    }
    // The rule is said in words that tell what to send.
    let err = w
        .ui("space.new", json!({ "accent": 8 }))
        .err()
        .ok_or("8 was accepted")?;
    assert!(err.message.contains("0 to 7"), "{}", err.message);
    assert_eq!(w.state().spaces.list().len(), 3, "nothing was made");
    assert_eq!(w.current(), sid(1));
    Ok(())
}

#[test]
fn space_set_accent_colours_the_current_or_a_named_space_and_writes_the_list() -> Res<()> {
    let mut w = W::standard()?;
    let here = w.here();
    w.ui("space.setAccent", json!({ "accent": 3 }))?; // no space: the current one
    assert_eq!(accents(&w), [3, 0, 0]);
    w.ui("space.setAccent", json!({ "space": 2, "accent": 7 }))?; // a parked space
    assert_eq!(accents(&w), [3, 7, 0]);
    let doc = w.last_spaces()?;
    let written: Vec<u8> = doc.list.iter().map(|s| s.accent).collect();
    assert_eq!(written, [3, 7, 0]);
    assert_eq!(doc.current, sid(1), "a colour does not switch space");
    assert_eq!(w.current(), sid(1));
    assert_eq!(w.here(), here, "and touches no tab");
    assert_eq!(w.parked(2), ["pin2.test", "b1.test", "b2.test"]);
    // Back to neutral is a colour too.
    w.ui("space.setAccent", json!({ "accent": 0 }))?;
    assert_eq!(accents(&w), [0, 7, 0]);
    // The same colour again says nothing and writes nothing.
    let writes = w.host.persisted.len();
    w.ui("space.setAccent", json!({ "space": 2, "accent": 7 }))?;
    assert_eq!(w.host.persisted.len(), writes);
    // The script surface may colour a space as well.
    w.script("space.setAccent", json!({ "space": 3, "accent": 4 }))?;
    assert_eq!(accents(&w), [0, 7, 4]);
    Ok(())
}

#[test]
fn space_set_accent_checks_its_params() -> Res<()> {
    let mut w = W::standard()?;
    for bad in [
        json!({ "accent": 8 }),
        json!({ "accent": 255 }),
        json!({ "accent": 256 }),
        json!({ "accent": -1 }),
        json!({ "accent": "3" }),
        json!({ "accent": 2.5 }),
        json!({ "accent": null }),
        json!({}),
        json!({ "space": 2 }),
        json!({ "space": 2, "accent": 1, "icon": "x" }),
    ] {
        assert_eq!(
            code(w.ui("space.setAccent", bad.clone()))?,
            ErrorCode::BadParams,
            "{bad}"
        );
    }
    let err = w
        .ui("space.setAccent", json!({ "accent": 9 }))
        .err()
        .ok_or("9 was accepted")?;
    assert!(err.message.contains("0 to 7"), "{}", err.message);
    assert_eq!(
        code(w.ui("space.setAccent", json!({ "space": 9, "accent": 1 })))?,
        ErrorCode::NotFound
    );
    assert_eq!(accents(&w), [0, 0, 0], "nothing changed");
    Ok(())
}

#[test]
fn renaming_can_carry_a_colour_and_an_unchanged_name_still_takes_it() -> Res<()> {
    let mut w = W::standard()?;
    w.ui(
        "space.rename",
        json!({ "space": 2, "name": " Job ", "accent": 5 }),
    )?;
    let two = w.state().spaces.get(sid(2)).cloned().ok_or("no space 2")?;
    assert_eq!((two.name.as_str(), two.accent), ("Job", 5));
    // The same name and a new colour: the colour is the change.
    w.ui(
        "space.rename",
        json!({ "space": 2, "name": "Job", "accent": 6 }),
    )?;
    assert_eq!(accents(&w), [0, 6, 0]);
    // No colour in the params leaves the colour alone.
    w.ui("space.rename", json!({ "space": 2, "name": "Work" }))?;
    assert_eq!(accents(&w), [0, 6, 0]);
    // A colour that is none refuses the whole rename: the name does not change either.
    assert_eq!(
        code(w.ui(
            "space.rename",
            json!({ "space": 2, "name": "Nope", "accent": 8 })
        ))?,
        ErrorCode::BadParams
    );
    assert_eq!(
        w.state().spaces.get(sid(2)).map(|s| s.name.as_str()),
        Some("Work")
    );
    Ok(())
}

// ---- the Agent Space's tabs while the flag is off (MCP 3e follow-up) ------------------------------

/// The flag off, space 3 is the Agent Space: Personal has a pin and `a.test` (selected); Agent has
/// `ag1.test` and `ag2.test` (the second remembered); space 2 has `b.test`.
fn agent_aside_world() -> Res<W> {
    let list = vec![
        space(1, "Personal", true),
        space(2, "Work", true),
        Space {
            agent: true,
            icon: "🤖".to_owned(),
            ..space(3, "Agent", false)
        },
    ];
    let state = BrowserState {
        spaces: Spaces::from_parts(list, SpaceId::FIRST),
        ..BrowserState::default()
    };
    assert!(!state.settings.flags.spaces);
    let clock = Arc::new(FakeClock::new(1_000));
    let mut w = W {
        engine: Engine::new(Registry::build(cmds::all())?, state, clock.clone()),
        web: FakeWeb::new(),
        host: FakeHost::new(),
        clock,
    };
    w.restore(session(
        1,
        &[("pin1.test", true), ("a.test", false)],
        Some(1),
        vec![
            (2, vec![("b.test", false)], Some(0)),
            (3, vec![("ag1.test", false), ("ag2.test", false)], Some(1)),
        ],
    ))?;
    Ok(w)
}

/// With the flag off the window shows the Agent Space's tabs after the person's. A click on one
/// (`tab.select` from the window) enters the Agent Space with that tab on screen, as a switch with
/// the flag on would; the person's tabs are then the ones aside, and a click on one goes back.
/// Scripts, agent sessions and other spaces are not changed.
#[test]
fn with_spaces_off_the_window_selects_an_agent_tab_and_comes_back() -> Res<()> {
    let mut w = agent_aside_world()?;
    assert_eq!(w.current(), SpaceId::FIRST);
    assert_eq!(w.selected().as_deref(), Some("a.test"));
    let ag1 = w.id("ag1.test")?;
    // A tab of another space is not the window's to select, nor a script's (as before).
    let b = w.id("b.test")?;
    assert_eq!(
        code(w.ui("tab.select", json!({ "id": b.0 })))?,
        ErrorCode::NotFound
    );
    assert_eq!(
        code(w.ui("tab.close", json!({ "id": b.0 })))?,
        ErrorCode::NotFound
    );
    assert_eq!(
        code(w.script("tab.select", json!({ "id": ag1.0 })))?,
        ErrorCode::NotFound
    );
    assert_eq!(w.current(), SpaceId::FIRST);

    // The click: the Agent Space is entered, ag1 (not its remembered ag2) is shown and woken on the
    // Agent Space's own store. The flag stays off.
    w.ui("tab.select", json!({ "id": ag1.0 }))?;
    assert_eq!(w.current(), sid(3));
    assert_eq!(w.selected().as_deref(), Some("ag1.test"));
    assert_eq!(w.life("ag1.test")?, Life::Active);
    assert_eq!(
        w.life("ag2.test")?,
        Life::Record,
        "only the tab shown wakes"
    );
    assert!(!w.state().settings.flags.spaces);
    let (host, store) = w.created_with().pop().ok_or("a view")?;
    assert_eq!(host, "ag1.test");
    assert!(
        matches!(store, StoreKey::Space(_, s) if s == sid(3)),
        "{store:?}"
    );
    assert_eq!(w.parked(1), ["pin1.test", "a.test"]);

    // Back: a click on the person's tab enters the first space with it shown.
    let a = w.id("a.test")?;
    w.ui("tab.select", json!({ "id": a.0 }))?;
    assert_eq!(w.current(), SpaceId::FIRST);
    assert_eq!(w.selected().as_deref(), Some("a.test"));

    // With the flag on nothing is aside: the window selects only in the space it is in.
    w.ui(
        "settings.set",
        json!({ "key": "flags.spaces", "value": true }),
    )?;
    assert_eq!(
        code(w.ui("tab.select", json!({ "id": ag1.0 })))?,
        ErrorCode::NotFound
    );
    Ok(())
}

/// The × on a tab shown aside closes it where it is, without going there. The last tab of the first
/// space closed that way from the Agent Space takes the person back to a blank tab there.
#[test]
fn with_spaces_off_an_aside_tab_closes_in_its_own_space() -> Res<()> {
    let mut w = agent_aside_world()?;
    let ag2 = w.id("ag2.test")?;
    w.ui("tab.close", json!({ "id": ag2.0 }))?;
    assert_eq!(w.current(), SpaceId::FIRST);
    assert_eq!(w.selected().as_deref(), Some("a.test"));
    assert_eq!(w.parked(3), ["ag1.test"]);
    // A script's close of it is refused, as before.
    let ag1 = w.id("ag1.test")?;
    assert_eq!(
        code(w.script("tab.close", json!({ "id": ag1.0 })))?,
        ErrorCode::NotFound
    );

    // In the Agent Space, the person's tabs are aside: closing one stays here.
    w.ui("tab.select", json!({ "id": ag1.0 }))?;
    let pin = w.id("pin1.test")?;
    w.ui("tab.close", json!({ "id": pin.0 }))?;
    assert_eq!(w.current(), sid(3));
    assert_eq!(w.parked(1), ["a.test"]);
    // Its last one: back to the first space, on a blank tab.
    let a = w.id("a.test")?;
    w.ui("tab.close", json!({ "id": a.0 }))?;
    assert_eq!(w.current(), SpaceId::FIRST);
    assert_eq!(w.here(), ["blank"]);
    assert_eq!(w.parked(3), ["ag1.test"]);
    Ok(())
}

// ---- the New Tab page's sites (window.setNewTab) ---------------------------------------------------

fn pin(host: &str) -> NewTabShortcut {
    NewTabShortcut {
        label: host.to_owned(),
        url: format!("https://{host}/"),
    }
}

/// The pinned sites the current space shows.
fn pins(w: &W) -> Vec<String> {
    w.state()
        .new_tab()
        .pinned_shortcuts
        .iter()
        .map(|s| s.label.clone())
        .collect()
}

/// What the page does: the settings as shown, changed by `f`, saved.
fn change(w: &mut W, f: impl FnOnce(&mut NewTabSettings)) -> Res<()> {
    let mut next = w.state().new_tab().into_owned();
    f(&mut next);
    let kept = w.ui("window.setNewTab", json!({ "settings": next }))?;
    assert_eq!(kept, serde_json::to_value(w.state().new_tab().as_ref())?);
    Ok(())
}

/// `W::standard`'s spaces with one shared pin and one shared dismissed site.
fn with_shared_sites(on: bool) -> Res<W> {
    let mut w = W::new(false)?;
    w.restore(session(1, &[("a.test", false)], Some(0), vec![]))?;
    change(&mut w, |n| {
        n.pinned_shortcuts.push(pin("shared.example"));
        n.hidden_hosts.insert("gone.example".to_owned());
    })?;
    if on {
        w.ui(
            "settings.set",
            json!({ "key": "flags.spaces", "value": true }),
        )?;
    }
    Ok(w)
}

#[test]
fn the_first_change_in_a_space_copies_the_shared_sites_and_no_other_space_moves() -> Res<()> {
    let mut w = with_shared_sites(true)?;
    let shared = w.state().settings.new_tab.clone();
    w.ui("space.enter", json!({ "space": 2 }))?;
    assert_eq!(
        pins(&w),
        ["shared.example"],
        "nothing is gone after the update"
    );
    change(&mut w, |n| n.pinned_shortcuts.push(pin("work.example")))?;
    assert_eq!(pins(&w), ["shared.example", "work.example"]);
    assert!(w.state().new_tab().hidden_hosts.contains("gone.example"));
    let doc = w.last_spaces()?;
    assert_eq!(doc.list, w.state().spaces.list(), "and it is written");
    assert_eq!(
        w.state().settings.new_tab,
        shared,
        "the shared ones are as they were"
    );
    for other in [1, 3] {
        w.ui("space.enter", json!({ "space": other }))?;
        assert_eq!(pins(&w), ["shared.example"], "space {other}");
        assert!(w.state().spaces.current_space().new_tab.is_none());
    }
    Ok(())
}

#[test]
fn an_emptied_set_stays_empty_and_a_deleted_space_takes_its_set_with_it() -> Res<()> {
    let mut w = with_shared_sites(true)?;
    w.ui("space.enter", json!({ "space": 2 }))?;
    change(&mut w, |n| {
        n.pinned_shortcuts.clear();
        n.hidden_hosts.clear();
    })?;
    assert!(pins(&w).is_empty());
    w.ui("space.enter", json!({ "space": 1 }))?;
    assert_eq!(pins(&w), ["shared.example"]);
    w.ui("space.enter", json!({ "space": 2 }))?;
    assert!(
        pins(&w).is_empty(),
        "it does not fall back to the shared ones"
    );
    w.ui("space.delete", json!({ "space": 2 }))?;
    assert!(w.last_spaces()?.list.iter().all(|s| s.new_tab.is_none()));
    // The next space is a new one: it starts from the shared ones.
    w.ui("space.new", json!({}))?;
    assert_eq!(pins(&w), ["shared.example"]);
    Ok(())
}

/// The look of the page is one for all spaces: changing it gives a space no set of its own, and
/// changing both in one call sends each where it belongs. What changes nothing writes nothing.
#[test]
fn the_look_of_the_page_stays_shared() -> Res<()> {
    let mut w = with_shared_sites(true)?;
    w.ui("space.enter", json!({ "space": 2 }))?;
    change(&mut w, |n| n.compact_tiles = true)?;
    assert!(w.state().spaces.current_space().new_tab.is_none());
    assert!(w.state().settings.new_tab.compact_tiles);
    change(&mut w, |n| {
        n.show_titles = false;
        n.pinned_shortcuts.push(pin("work.example"));
    })?;
    let written = w.host.persisted.len();
    change(&mut w, |_| ())?;
    assert_eq!(w.host.persisted.len(), written);
    w.ui("space.enter", json!({ "space": 1 }))?;
    assert_eq!(pins(&w), ["shared.example"]);
    assert!(!w.state().new_tab().show_titles);
    Ok(())
}

#[test]
fn with_spaces_off_the_sites_are_the_shared_ones_as_before() -> Res<()> {
    let mut w = with_shared_sites(false)?;
    change(&mut w, |n| n.pinned_shortcuts.push(pin("more.example")))?;
    assert_eq!(
        w.state().settings.new_tab.pinned_shortcuts,
        [pin("shared.example"), pin("more.example")]
    );
    assert!(w.state().spaces.list().iter().all(|s| s.new_tab.is_none()));
    Ok(())
}

/// A script may change space, but it can neither read a space's sites nor change them.
#[test]
fn a_script_can_neither_read_nor_change_a_spaces_sites() -> Res<()> {
    let mut w = with_shared_sites(true)?;
    w.ui("space.enter", json!({ "space": 2 }))?;
    change(&mut w, |n| {
        n.pinned_shortcuts.push(pin("own-secret.example"))
    })?;
    let before = w.state().spaces.clone();
    let settings = json!({ "settings": NewTabSettings::default() });
    assert_eq!(
        code(w.script("window.setNewTab", settings))?,
        ErrorCode::SurfaceDenied
    );
    assert_eq!(w.state().spaces, before);
    for (id, params) in [
        ("window.probe", json!({})),
        ("space.enter", json!({ "space": 1 })),
        ("space.enter", json!({ "space": 2 })),
    ] {
        let said = w.script(id, params)?.to_string();
        assert!(!said.contains("own-secret"), "{id}: {said}");
    }
    Ok(())
}
