//! Split view (#28, Stream A): two pages side by side, through `Engine::execute` with the registry
//! the app builds and the fake web engine. Plan `docs/plans/2026-12-11-emblem-split-view-plan.md`,
//! decisions 2 to 5 and 9.
//!
//! Every step checks two things: the state tells the truth about the web views (`views_agree`), and
//! R1 with two pages on screen (`r1`): at most two tabs are `Active`, every `Active` tab is on screen,
//! and every tab on screen that has a view is `Active`.

use std::error::Error;
use std::sync::Arc;

use emblem_blueprint::{Flags, Settings};
use emblem_domain::{BrowserState, Life, Tab};
use emblem_engine::{
    Call, Effect, Engine, EngineError, Outcome, Registry, WebEvent, cmds,
    cmds::{CANT_SPLIT_MESSAGE, NO_SPLIT_MESSAGE},
};
use emblem_primitives::{ErrorCode, SpaceId, TabId};
use emblem_store::Record;
use emblem_testkit::{FakeClock, FakeHost, FakeWeb};
use serde_json::{Value, json};

type Res<T> = Result<T, Box<dyn Error>>;

const MIN: u64 = 60_000;
/// `Settings::default().sleep_after_ms`.
const SLEEP_AFTER: u64 = 15 * MIN;

struct W {
    engine: Engine,
    web: FakeWeb,
    host: FakeHost,
    clock: Arc<FakeClock>,
}

impl W {
    /// A test world with `split_view` on (and the flags `more` turns on).
    fn on_with(more: impl FnOnce(&mut Flags)) -> Res<W> {
        let mut flags = Flags {
            split_view: true,
            ..Flags::default()
        };
        more(&mut flags);
        W::with_state(BrowserState {
            world_is_test: true,
            kill_for_test: true,
            settings: Settings {
                flags,
                ..Settings::default()
            },
            ..BrowserState::default()
        })
    }

    fn on() -> Res<W> {
        W::on_with(|_| {})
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
        self.check()?;
        match out? {
            Outcome::Ready(v) => Ok(v),
            Outcome::Pending(r) => Ok(json!({ "pending": r.0 })),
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
        let out = self.engine.on_web_event(e, &mut self.web, &mut self.host);
        self.check()?;
        out
    }

    fn check(&self) -> Result<(), EngineError> {
        self.views_agree()?;
        self.r1()
    }

    /// The tabs whose life has a view (in every space) are the tabs the web engine holds a live
    /// view for; each has a surface, and no view was made over a live one.
    fn views_agree(&self) -> Result<(), EngineError> {
        let mut in_state: Vec<TabId> = self
            .state()
            .tabs_everywhere()
            .filter(|t| t.life.has_view())
            .map(|t| t.id)
            .collect();
        in_state.sort();
        let wrong_surface = self
            .state()
            .tabs_everywhere()
            .any(|t| t.life.has_view() != t.surface.is_some());
        if in_state != self.web.live() || wrong_surface || !self.web.overwritten.is_empty() {
            return Err(internal(format!(
                "views disagree: state {in_state:?}, web engine {:?}",
                self.web.live()
            )));
        }
        Ok(())
    }

    /// R1 with split view: at most two `Active` tabs, all on screen, and every tab on screen that
    /// has a view is `Active`.
    fn r1(&self) -> Result<(), EngineError> {
        let st = self.state();
        let active: Vec<TabId> = st
            .tabs_everywhere()
            .filter(|t| t.life == Life::Active)
            .map(|t| t.id)
            .collect();
        if active.len() > 2 {
            return Err(internal(format!("more than two Active tabs: {active:?}")));
        }
        if let Some(off) = active.iter().find(|id| !st.on_screen(**id)) {
            return Err(internal(format!("tab {} is Active off screen", off.0)));
        }
        let on = st.strip.on_screen(st.settings.flags.split_view);
        for id in on.iter() {
            if let Some(t) = st.strip.get(id)
                && t.life.has_view()
                && t.life != Life::Active
            {
                return Err(internal(format!(
                    "tab {} is on screen with a view but {:?}",
                    id.0, t.life
                )));
            }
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

    fn life(&self, id: TabId) -> Res<Life> {
        Ok(self.tab(id)?.life)
    }

    fn ids(&self) -> Vec<TabId> {
        self.state().strip.tabs.iter().map(|t| t.id).collect()
    }

    fn selected(&self) -> Option<TabId> {
        self.state().strip.selected
    }

    /// The pair on screen as (left, right, permille).
    fn pair(&self) -> Option<(TabId, TabId, u16)> {
        self.state()
            .shown_pair()
            .map(|p| (p.left, p.right, p.permille))
    }

    fn open(&mut self, url: &str) -> Res<TabId> {
        id_of(&self.ui("tab.new", json!({ "url": url }))?)
    }

    fn select(&mut self, id: TabId) -> Res<()> {
        self.ui("tab.select", json!({ "id": id.0 }))?;
        Ok(())
    }

    /// `split.open {}` from the window: the new right page.
    fn split(&mut self) -> Res<TabId> {
        let shown = self.ui("split.open", json!({}))?;
        Ok(serde_json::from_value(shown["right"].clone())?)
    }

    /// The selected tab with a page, split with a page of its own: (left, right), right focused.
    fn split_pages(&mut self, left: &str, right: &str) -> Res<(TabId, TabId)> {
        let l = self.open(left)?;
        let r = self.split()?;
        self.ui("tab.navigate", json!({ "id": r.0, "url": right }))?;
        Ok((l, r))
    }

    /// How many effects the web engine got so far.
    fn effects(&self) -> usize {
        self.web.applied.len()
    }

    fn effects_since(&self, from: usize) -> &[Effect] {
        self.web.applied.get(from..).unwrap_or(&[])
    }

    fn last_session(&self) -> Option<emblem_domain::SessionDoc> {
        self.host.persisted.iter().rev().find_map(|r| match r {
            Record::Session(doc) => Some(doc.clone()),
            _ => None,
        })
    }

    fn pip_asked(&self) -> Vec<TabId> {
        self.web
            .applied
            .iter()
            .filter_map(|e| match e {
                Effect::PictureInPicture { tab, .. } => Some(*tab),
                _ => None,
            })
            .collect()
    }
}

fn internal(message: String) -> EngineError {
    EngineError::new(ErrorCode::Internal, message)
}

fn id_of(v: &Value) -> Res<TabId> {
    Ok(serde_json::from_value(v["id"].clone())?)
}

fn unavailable(r: Result<Value, EngineError>, message: &str) -> Res<()> {
    match r {
        Ok(v) => Err(format!("expected Unavailable \"{message}\", got {v}").into()),
        Err(e) if e.code == ErrorCode::Unavailable && e.message == message => Ok(()),
        Err(e) => Err(format!("expected Unavailable \"{message}\", got {e:?}").into()),
    }
}

const A: &str = "https://a.example/";
const B: &str = "https://b.example/";
const C: &str = "https://c.example/";
const D: &str = "https://d.example/";

// ---- split.open ---------------------------------------------------------------------------------

#[test]
fn split_open_gives_a_blank_right_page_paired_selected_with_the_field() -> Res<()> {
    let mut w = W::on()?;
    let a = w.open(A)?;
    let before = w.effects();
    let shown = w.ui("split.open", json!({}))?;
    let r: TabId = serde_json::from_value(shown["right"].clone())?;
    assert_eq!(
        shown,
        json!({ "left": a.0, "right": r.0, "permille": 500, "focused": r.0 })
    );
    assert_eq!(w.ids(), [a, r]);
    assert_eq!(w.pair(), Some((a, r, 500)));
    assert_eq!(w.selected(), Some(r));
    assert!(w.tab(r)?.is_blank());
    assert!(!w.tab(r)?.private);
    // The field has the keyboard, and no view is made for a blank page.
    assert_eq!(w.effects_since(before), [Effect::FocusField]);
    assert_eq!(w.life(a)?, Life::Active, "the left page stays live");
    // Its first address makes its view, and it lands `Active` beside the left page.
    let before = w.effects();
    w.ui("tab.navigate", json!({ "id": r.0, "url": B }))?;
    assert!(
        w.effects_since(before)
            .iter()
            .any(|e| matches!(e, Effect::CreateView { tab, .. } if *tab == r))
    );
    assert_eq!((w.life(a)?, w.life(r)?), (Life::Active, Life::Active));
    // With a pair on screen, it focuses the right page.
    w.ui("split.focus", json!({ "side": "left" }))?;
    let again = w.ui("split.open", json!({}))?;
    assert_eq!(again["focused"], json!(r.0));
    assert_eq!(w.selected(), Some(r));
    assert_eq!(w.ids(), [a, r], "no tab opened");
    Ok(())
}

#[test]
fn split_open_with_a_tab_pairs_it_beside_the_selected_one() -> Res<()> {
    let mut w = W::on()?;
    let a = w.open(A)?;
    let b = w.open(B)?;
    let c = w.open(C)?;
    w.select(c)?;
    let shown = w.ui("split.open", json!({ "tab": a.0 }))?;
    assert_eq!(shown["left"], json!(c.0));
    assert_eq!(shown["right"], json!(a.0));
    assert_eq!(
        w.ids(),
        [b, c, a],
        "the tab moved right of the selected one"
    );
    assert_eq!(w.pair(), Some((c, a, 500)));
    assert_eq!(w.selected(), Some(a));
    assert_eq!((w.life(c)?, w.life(a)?), (Life::Active, Life::Active));
    assert_eq!(w.life(b)?, Life::Background);
    // The selected tab itself, an unknown tab: refused or not found.
    w.ui("split.separate", json!({}))?;
    unavailable(
        w.ui("split.open", json!({ "tab": a.0 })),
        CANT_SPLIT_MESSAGE,
    )?;
    let missing = w.ui("split.open", json!({ "tab": 999 }));
    assert_eq!(missing.map_err(|e| e.code).err(), Some(ErrorCode::NotFound));
    Ok(())
}

#[test]
fn a_private_split_gives_a_private_partner_and_mixed_kinds_are_refused() -> Res<()> {
    let mut w = W::on()?;
    let normal = w.open(A)?;
    let private = id_of(&w.ui("tab.new", json!({ "url": B, "private": true }))?)?;
    let r = w.split()?;
    assert!(w.tab(r)?.private, "the partner is of the same kind");
    assert_eq!(w.pair(), Some((private, r, 500)));
    w.ui("split.closeBoth", json!({}))?;
    w.select(normal)?;
    let other = id_of(&w.ui("tab.new", json!({ "url": C, "private": true }))?)?;
    w.select(normal)?;
    unavailable(
        w.ui("split.open", json!({ "tab": other.0 })),
        CANT_SPLIT_MESSAGE,
    )?;
    assert_eq!(w.pair(), None);
    Ok(())
}

#[test]
fn a_pin_an_internal_page_or_a_reader_cannot_be_split() -> Res<()> {
    let mut w = W::on()?;
    let a = w.open(A)?;
    w.ui("tab.pin", json!({ "id": a.0, "pinned": true }))?;
    unavailable(w.ui("split.open", json!({})), CANT_SPLIT_MESSAGE)?;
    w.ui("page.open", json!({ "page": "history" }))?;
    unavailable(w.ui("split.open", json!({})), CANT_SPLIT_MESSAGE)?;
    let b = w.open(B)?;
    unavailable(
        w.ui("split.open", json!({ "tab": a.0 })),
        CANT_SPLIT_MESSAGE,
    )?;
    assert_eq!(w.selected(), Some(b));
    assert!(w.state().strip.splits.is_empty());
    Ok(())
}

// ---- focus, swap, separate, close both, resize ----------------------------------------------------

#[test]
fn focus_moves_the_selection_inside_the_pair_and_asks_nothing() -> Res<()> {
    let mut w = W::on()?;
    let (l, r) = w.split_pages(A, B)?;
    let before = w.effects();
    for (side, want) in [
        ("left", l),
        ("right", r),
        ("other", l),
        ("other", r),
        ("right", r),
    ] {
        let shown = w.ui("split.focus", json!({ "side": side }))?;
        assert_eq!(shown["focused"], json!(want.0), "{side}");
        assert_eq!(w.selected(), Some(want), "{side}");
        assert_eq!((w.life(l)?, w.life(r)?), (Life::Active, Life::Active));
    }
    assert_eq!(
        w.effects_since(before),
        [],
        "no effect: both pages are live"
    );
    Ok(())
}

#[test]
fn swap_separate_close_both_and_resize() -> Res<()> {
    let mut w = W::on()?;
    let c = w.open(C)?;
    let (l, r) = w.split_pages(A, B)?;
    // Resize clamps; swap mirrors the share and the order.
    let shown = w.ui("split.resize", json!({ "permille": 300 }))?;
    assert_eq!(shown["permille"], json!(300));
    assert_eq!(
        w.ui("split.resize", json!({ "permille": 5 }))?["permille"],
        json!(200)
    );
    w.ui("split.resize", json!({ "permille": 300 }))?;
    let swapped = w.ui("split.swap", json!({}))?;
    assert_eq!(
        swapped,
        json!({ "left": r.0, "right": l.0, "permille": 700, "focused": r.0 })
    );
    assert_eq!(w.ids(), [c, r, l]);
    assert_eq!(w.pair(), Some((r, l, 700)));
    // Separate: the focused page stays, the other steps back.
    w.ui("split.separate", json!({}))?;
    assert_eq!(w.pair(), None);
    assert_eq!(w.selected(), Some(r));
    assert_eq!((w.life(r)?, w.life(l)?), (Life::Active, Life::Background));
    unavailable(w.ui("split.swap", json!({})), NO_SPLIT_MESSAGE)?;
    // Paired again, then both closed: two closed entries, two reopens, no pair.
    w.ui("split.open", json!({ "tab": l.0 }))?;
    assert_eq!(w.pair(), Some((r, l, 500)));
    let closed_before = w.state().strip.closed.len();
    w.ui("split.closeBoth", json!({}))?;
    assert_eq!(w.ids(), [c]);
    assert_eq!(w.state().strip.closed.len(), closed_before + 2);
    assert_eq!(w.selected(), Some(c));
    assert_eq!(w.life(c)?, Life::Active);
    assert!(w.web.destroyed.contains(&l) && w.web.destroyed.contains(&r));
    w.ui("tab.reopen", json!({}))?;
    w.ui("tab.reopen", json!({}))?;
    assert_eq!(w.ids(), [c, r, l], "back where they were");
    assert_eq!(w.pair(), None, "two plain tabs");
    Ok(())
}

#[test]
fn close_both_of_the_last_two_tabs_leaves_a_blank_one() -> Res<()> {
    let mut w = W::on()?;
    w.split_pages(A, B)?;
    w.ui("split.closeBoth", json!({}))?;
    assert_eq!(w.state().strip.tabs.len(), 1);
    let t = w.selected().ok_or("nothing selected")?;
    assert!(w.tab(t)?.is_blank());
    Ok(())
}

#[test]
fn commands_without_a_pair_say_so() -> Res<()> {
    let mut w = W::on()?;
    w.open(A)?;
    for (id, params) in [
        ("split.focus", json!({ "side": "left" })),
        ("split.swap", json!({})),
        ("split.rotate", json!({})),
        ("split.separate", json!({})),
        ("split.closeBoth", json!({})),
        ("split.resize", json!({ "permille": 400 })),
    ] {
        unavailable(w.ui(id, params.clone()), NO_SPLIT_MESSAGE)?;
        unavailable(w.script(id, params), NO_SPLIT_MESSAGE)?;
    }
    Ok(())
}

// ---- when the pair holds (decision 3) -----------------------------------------------------------

#[test]
fn closing_one_page_selects_the_other_and_ends_the_pair() -> Res<()> {
    let mut w = W::on()?;
    let c = w.open(C)?;
    let (l, r) = w.split_pages(A, B)?;
    w.open("https://d.example/")?;
    w.select(r)?;
    w.ui("tab.close", json!({ "id": r.0 }))?;
    assert_eq!(w.selected(), Some(l), "the other page, not the neighbour");
    assert_eq!(w.life(l)?, Life::Active);
    assert_eq!(w.pair(), None);
    // The left page closed while the right is focused: the right one stays.
    let r2 = w.split()?;
    w.ui("tab.navigate", json!({ "id": r2.0, "url": B }))?;
    w.ui("tab.close", json!({ "id": l.0 }))?;
    assert_eq!(w.selected(), Some(r2));
    assert_eq!(w.life(r2)?, Life::Active);
    assert_eq!(w.pair(), None);
    assert_eq!(w.life(c)?, Life::Background);
    Ok(())
}

/// `split.rotate {}` flips the pair on screen between side-by-side (`columns`) and stacked
/// (`rows`), keeping the pages, selection, share, and R1 (two Active tabs); swap and resize keep
/// the axis, and the axis round-trips through the session.
#[test]
fn split_rotate_flips_axis_keeps_pages_and_round_trips_through_session() -> Res<()> {
    let mut w = W::on()?;
    let (l, r) = w.split_pages(A, B)?;
    w.ui("split.resize", json!({ "permille": 350 }))?;
    assert_eq!(
        w.state().strip.splits[0].axis,
        emblem_domain::tabs::SplitAxis::Columns
    );
    // Rotate to Rows: wire output carries `"axis": "rows"`, both pages stay Active.
    let rotated = w.ui("split.rotate", json!({}))?;
    assert_eq!(
        rotated,
        json!({ "left": l.0, "right": r.0, "permille": 350, "focused": r.0, "axis": "rows" })
    );
    assert_eq!(
        w.state().strip.splits[0].axis,
        emblem_domain::tabs::SplitAxis::Rows
    );
    assert_eq!((w.life(l)?, w.life(r)?), (Life::Active, Life::Active));
    // Swap and resize preserve `Rows`.
    let swapped = w.ui("split.swap", json!({}))?;
    assert_eq!(swapped["axis"], json!("rows"));
    assert_eq!(
        w.state().strip.splits[0].axis,
        emblem_domain::tabs::SplitAxis::Rows
    );
    let resized = w.ui("split.resize", json!({ "permille": 400 }))?;
    assert_eq!(resized["axis"], json!("rows"));
    // Rotate back to Columns: wire output omits `"axis"`.
    let back = w.ui("split.rotate", json!({}))?;
    assert_eq!(
        back,
        json!({ "left": r.0, "right": l.0, "permille": 400, "focused": r.0 })
    );
    assert_eq!(
        w.state().strip.splits[0].axis,
        emblem_domain::tabs::SplitAxis::Columns
    );
    Ok(())
}

/// `split.join {tab, with, side}` pairs any two splittable tabs on the requested side (moving `tab`
/// beside `with`, leaving any existing pair first), selects `tab`, and wakes both pages.
#[test]
fn split_join_pairs_on_either_side_from_either_direction_and_leaves_old_pairs() -> Res<()> {
    let mut w = W::on()?;
    let a = w.open(A)?;
    let b = w.open(B)?;
    let c = w.open(C)?;
    let d = w.open(D)?;
    assert_eq!(w.ids(), [a, b, c, d]);
    // Put `d` (after `b`) on the RIGHT of `b`: [a, b, d, c], paired (b, d), `d` selected.
    let shown = w.ui(
        "split.join",
        json!({ "tab": d.0, "with": b.0, "side": "right" }),
    )?;
    assert_eq!(
        shown,
        json!({ "left": b.0, "right": d.0, "permille": 500, "focused": d.0 })
    );
    assert_eq!(w.ids(), [a, b, d, c]);
    assert_eq!(w.selected(), Some(d));
    assert_eq!(w.pair(), Some((b, d, 500)));
    assert_eq!((w.life(b)?, w.life(d)?), (Life::Active, Life::Active));
    // Put `a` (before `c`) on the LEFT of `c`: [b, d, a, c], paired (a, c), `a` selected, while
    // (b, d) stays paired in the strip.
    let shown2 = w.ui(
        "split.join",
        json!({ "tab": a.0, "with": c.0, "side": "left" }),
    )?;
    assert_eq!(
        shown2,
        json!({ "left": a.0, "right": c.0, "permille": 500, "focused": a.0 })
    );
    assert_eq!(w.ids(), [b, d, a, c]);
    assert_eq!(w.selected(), Some(a));
    assert_eq!(w.pair(), Some((a, c, 500)));
    assert_eq!(w.state().strip.splits.len(), 2);
    // `d` is already in pair (b, d): joining `d` onto `c` (also in pair (a, c)) leaves BOTH old
    // pairs first; `d` (before `c`) goes to the RIGHT of `c` → [b, a, c, d], paired (c, d).
    let shown3 = w.ui(
        "split.join",
        json!({ "tab": d.0, "with": c.0, "side": "right" }),
    )?;
    assert_eq!(
        shown3,
        json!({ "left": c.0, "right": d.0, "permille": 500, "focused": d.0 })
    );
    assert_eq!(w.ids(), [b, a, c, d]);
    assert_eq!(w.selected(), Some(d));
    assert_eq!(w.state().strip.splits.len(), 1);
    assert_eq!(w.pair(), Some((c, d, 500)));
    // `c` (after `b`) on the LEFT of `b`: leaves (c, d) first → [c, b, a, d], paired (c, b).
    let shown4 = w.ui(
        "split.join",
        json!({ "tab": c.0, "with": b.0, "side": "left" }),
    )?;
    assert_eq!(
        shown4,
        json!({ "left": c.0, "right": b.0, "permille": 500, "focused": c.0 })
    );
    assert_eq!(w.ids(), [c, b, a, d]);
    assert_eq!(w.pair(), Some((c, b, 500)));
    assert_eq!(w.selected(), Some(c));
    Ok(())
}

/// `split.join` enforces the same rules as `split.open {tab}`: refuses self, pinned, internal,
/// reader, and mixed private/normal pairs with `CANT_SPLIT_MESSAGE`.
#[test]
fn split_join_refuses_self_pinned_internal_reader_and_mixed_privacy() -> Res<()> {
    let mut w = W::on()?;
    let a = w.open(A)?;
    let pinned = w.open(C)?;
    w.ui("tab.pin", json!({ "id": pinned.0, "pinned": true }))?;
    let settings = TabId(
        w.ui("tab.new", json!({ "url": "emblem://settings" }))?["id"]
            .as_u64()
            .ok_or("id")?,
    );
    let priv_tab = TabId(
        w.ui("tab.new", json!({ "url": D, "private": true }))?["id"]
            .as_u64()
            .ok_or("id")?,
    );
    let before = w.ids();
    for (tab, with) in [
        (a, a),
        (pinned, a),
        (a, pinned),
        (settings, a),
        (a, settings),
        (priv_tab, a),
        (a, priv_tab),
    ] {
        unavailable(
            w.ui(
                "split.join",
                json!({ "tab": tab.0, "with": with.0, "side": "right" }),
            ),
            CANT_SPLIT_MESSAGE,
        )?;
    }
    assert_eq!(w.ids(), before, "nothing moved on refusal");
    assert!(w.state().strip.splits.is_empty());
    Ok(())
}

/// The sidebar's pair row swaps its own pair, on screen or not (`split.swap {tab}`): the two pages
/// change places in the strip and mirror their share, without moving the selection. A tab in no
/// pair, or no tab, is refused.
#[test]
fn a_pair_row_swaps_its_own_pair_on_screen_or_not() -> Res<()> {
    let mut w = W::on()?;
    let (l, r) = w.split_pages(A, B)?;
    w.ui("split.resize", json!({ "permille": 300 }))?;
    let c = w.open(C)?;
    w.select(c)?;
    assert_eq!(w.pair(), None, "the pair is off screen");
    assert_eq!(w.ids(), [l, r, c]);
    // Off screen, named by its right page: the pages trade places and the share mirrors, while `c`
    // stays selected.
    let swapped = w.ui("split.swap", json!({ "tab": r.0 }))?;
    assert_eq!(
        swapped,
        json!({ "left": r.0, "right": l.0, "permille": 700, "focused": r.0 })
    );
    assert_eq!(w.ids(), [r, l, c]);
    assert_eq!(w.selected(), Some(c), "the selection does not move");
    assert_eq!(w.state().strip.splits.len(), 1);
    let stored = w.state().strip.splits[0];
    assert_eq!((stored.left, stored.right, stored.permille), (r, l, 700));
    // A tab in no pair, a tab that is not there: refused, nothing changes.
    for id in [c.0, 999] {
        unavailable(w.ui("split.swap", json!({ "tab": id })), NO_SPLIT_MESSAGE)?;
    }
    assert_eq!(w.ids(), [r, l, c]);
    // On screen, named by the unfocused page (`r` while `l` is selected): swaps and keeps `l`
    // focused.
    w.select(l)?;
    let on_screen = w.ui("split.swap", json!({ "tab": r.0 }))?;
    assert_eq!(
        on_screen,
        json!({ "left": l.0, "right": r.0, "permille": 300, "focused": l.0 })
    );
    assert_eq!(w.ids(), [l, r, c]);
    assert_eq!(w.selected(), Some(l));
    assert_eq!(w.pair(), Some((l, r, 300)));
    assert_eq!((w.life(l)?, w.life(r)?), (Life::Active, Life::Active));
    Ok(())
}

/// The sidebar's pair row takes its own pair apart, on screen or not (`split.separate {tab}`):
/// both pages stay open as plain tabs and the selection does not move. A tab in no pair, or no
/// tab, is refused.
#[test]
fn a_pair_row_separates_its_own_pair_on_screen_or_not() -> Res<()> {
    let mut w = W::on()?;
    let (l, r) = w.split_pages(A, B)?;
    let c = w.open(C)?;
    w.select(c)?;
    assert_eq!(w.pair(), None, "the pair is off screen");
    assert_eq!(w.state().strip.splits.len(), 1);
    w.ui("split.separate", json!({ "tab": r.0 }))?;
    assert!(w.state().strip.splits.is_empty());
    assert_eq!(w.selected(), Some(c), "the selection does not move");
    assert_eq!(w.ids().len(), 3, "both pages stay open");
    // A tab in no pair, a tab that is not there: refused, nothing changes.
    for id in [c.0, 999] {
        let err = w
            .ui("split.separate", json!({ "tab": id }))
            .expect_err("no pair to take apart");
        assert!(format!("{err}").contains("No split view"), "{err}");
    }
    // On screen, named by its left page: the same, the page stays selected and Active.
    let (l2, r2) = w.split_pages(A, B)?;
    w.select(l2)?;
    assert!(w.pair().is_some());
    w.ui("split.separate", json!({ "tab": l2.0 }))?;
    assert_eq!(w.pair(), None);
    assert_eq!(w.selected(), Some(l2));
    assert_eq!(w.life(l2)?, Life::Active);
    assert_ne!(w.life(r2)?, Life::Active, "the other page left the screen");
    let _ = l;
    Ok(())
}

/// The sidebar drops a pair's row as it drops one tab: `to` is the index of the row it lands on.
/// Dragged down onto the next row, the pair takes that row's place (one row down, not two);
/// dragged up, it lands where the row was.
#[test]
fn a_pair_row_dropped_on_a_row_takes_its_place_both_ways() -> Res<()> {
    let mut w = W::on()?;
    let (l, r) = w.split_pages(A, B)?;
    let c = w.open(C)?;
    let d = w.open(D)?;
    w.ui("tab.move", json!({ "id": c.0, "to": 2 }))?;
    w.ui("tab.move", json!({ "id": d.0, "to": 3 }))?;
    assert_eq!(w.ids(), [l, r, c, d]);
    // Down onto c (index 2): c moves up, the pair takes its place.
    w.ui("tab.move", json!({ "id": l.0, "to": 2 }))?;
    assert_eq!(w.ids(), [c, l, r, d]);
    // Down onto d (index 3).
    w.ui("tab.move", json!({ "id": l.0, "to": 3 }))?;
    assert_eq!(w.ids(), [c, d, l, r]);
    // Up onto c (index 0).
    w.ui("tab.move", json!({ "id": l.0, "to": 0 }))?;
    assert_eq!(w.ids(), [l, r, c, d]);
    w.select(l)?;
    assert_eq!(w.pair(), Some((l, r, 500)));
    Ok(())
}

#[test]
fn pin_move_new_tab_move_to_space_and_an_internal_page() -> Res<()> {
    let mut w = W::on_with(|f| f.spaces = true)?;
    let c = w.open(C)?;
    let (l, r) = w.split_pages(A, B)?;
    // ⌘T from the left page lands after the pair, which holds.
    w.ui("split.focus", json!({ "side": "left" }))?;
    let t = id_of(&w.ui("tab.new", json!({}))?)?;
    assert_eq!(w.ids(), [c, l, r, t]);
    w.ui("tab.close", json!({ "id": t.0 }))?;
    w.select(l)?;
    assert_eq!(w.pair(), Some((l, r, 500)));
    // `tab.move` of a page moves both.
    w.ui("tab.move", json!({ "id": l.0, "to": 0 }))?;
    assert_eq!(w.ids(), [l, r, c]);
    w.ui("tab.move", json!({ "id": r.0, "to": 2 }))?;
    assert_eq!(w.ids(), [c, l, r]);
    // A plain tab dropped between the pages goes after them.
    w.ui("tab.move", json!({ "id": c.0, "to": 1 }))?;
    assert_eq!(w.ids(), [l, r, c]);
    assert_eq!(w.pair(), Some((l, r, 500)));
    // Pin a page: separated.
    w.ui("tab.pin", json!({ "id": r.0, "pinned": true }))?;
    assert_eq!(w.pair(), None);
    assert_eq!(w.life(r)?, Life::Background);
    w.ui("tab.pin", json!({ "id": r.0, "pinned": false }))?;
    // A page to another space: separated, the other page stays selected.
    w.select(l)?;
    w.ui("tab.move", json!({ "id": r.0, "to": 1 }))?;
    w.ui("split.open", json!({ "tab": r.0 }))?;
    assert_eq!(w.pair(), Some((l, r, 500)));
    let made = w.ui("space.new", json!({}))?;
    let space: SpaceId = serde_json::from_value(made["space"].clone())?;
    w.ui("space.enter", json!({ "space": SpaceId::FIRST }))?;
    assert_eq!(w.pair(), Some((l, r, 500)), "back in the first space");
    w.ui("tab.moveToSpace", json!({ "tab": r.0, "space": space }))?;
    assert_eq!(w.pair(), None);
    assert_eq!(w.selected(), Some(l));
    assert_eq!(w.life(l)?, Life::Active);
    // A page that becomes an internal page: separated.
    let r3 = w.split()?;
    w.ui("tab.navigate", json!({ "id": r3.0, "url": B }))?;
    assert!(w.pair().is_some());
    w.ui(
        "tab.navigate",
        json!({ "id": r3.0, "url": "emblem://settings" }),
    )?;
    assert_eq!(w.pair(), None);
    assert_eq!(w.life(r3)?, Life::Internal);
    assert_eq!(w.life(l)?, Life::Background);
    Ok(())
}

#[test]
fn close_others_from_a_sleeping_pair_wakes_only_the_tab_kept() -> Res<()> {
    let mut w = W::on()?;
    let (l, r) = w.split_pages(A, B)?;
    let c = w.open(C)?;
    w.clock.advance(SLEEP_AFTER);
    w.internal("tabs.tick", json!({}))?;
    assert_eq!((w.life(l)?, w.life(r)?), (Life::Sleeping, Life::Sleeping));
    let before = w.effects();
    w.ui("tab.closeOthers", json!({ "id": l.0 }))?;
    assert_eq!(w.ids(), [l]);
    assert!(
        !w.effects_since(before)
            .contains(&Effect::RestoreView { tab: r })
    );
    assert_eq!(w.life(l)?, Life::Active);
    let _ = c;
    Ok(())
}

// ---- R1 with two pages on screen (decision 4) ----------------------------------------------------

#[test]
fn leaving_the_pair_backgrounds_both_and_they_sleep_and_wake_together() -> Res<()> {
    let mut w = W::on()?;
    let (l, r) = w.split_pages(A, B)?;
    w.clock.advance(SLEEP_AFTER * 2);
    let c = w.open(C)?;
    assert_eq!(
        (w.life(l)?, w.life(r)?, w.life(c)?),
        (Life::Background, Life::Background, Life::Active)
    );
    // Both were in use until now: neither sleeps before its 15 minutes.
    w.clock.advance(SLEEP_AFTER - 1);
    w.internal("tabs.tick", json!({}))?;
    assert_eq!(
        (w.life(l)?, w.life(r)?),
        (Life::Background, Life::Background)
    );
    w.clock.advance(1);
    w.internal("tabs.tick", json!({}))?;
    assert_eq!((w.life(l)?, w.life(r)?), (Life::Sleeping, Life::Sleeping));
    // Back to the left page: both wake, two restores.
    let before = w.effects();
    w.select(l)?;
    let restores: Vec<TabId> = w
        .effects_since(before)
        .iter()
        .filter_map(|e| match e {
            Effect::RestoreView { tab } => Some(*tab),
            _ => None,
        })
        .collect();
    assert_eq!(restores, [l, r]);
    assert_eq!((w.life(l)?, w.life(r)?), (Life::Active, Life::Active));
    assert_eq!(w.life(c)?, Life::Background);
    Ok(())
}

#[test]
fn critical_pressure_never_sleeps_the_partner() -> Res<()> {
    let mut w = W::on()?;
    let c = w.open(C)?;
    let (l, r) = w.split_pages(A, B)?;
    w.clock.advance(SLEEP_AFTER * 4);
    w.internal("tabs.memoryPressure", json!({ "level": "critical" }))?;
    assert_eq!((w.life(l)?, w.life(r)?), (Life::Active, Life::Active));
    assert_eq!(w.life(c)?, Life::Sleeping, "only the tab off screen sleeps");
    w.ui("split.focus", json!({ "side": "left" }))?;
    w.internal("tabs.memoryPressure", json!({ "level": "critical" }))?;
    assert_eq!((w.life(l)?, w.life(r)?), (Life::Active, Life::Active));
    Ok(())
}

#[test]
fn a_crash_in_the_unfocused_page_reloads_it_once() -> Res<()> {
    let mut w = W::on()?;
    let (l, r) = w.split_pages(A, B)?;
    assert_eq!(w.selected(), Some(r));
    w.web_event(WebEvent::ContentCrashed { tab: l })?;
    assert!(w.web.applied.contains(&Effect::Reload { tab: l }));
    assert_eq!(w.life(l)?, Life::Active, "reloaded on its view");
    // A second crash of the same view: no loop.
    w.web_event(WebEvent::ContentCrashed { tab: l })?;
    assert_eq!(
        w.life(l)?,
        Life::Crashed {
            auto_reloaded: true
        }
    );
    let reloads = w
        .web
        .applied
        .iter()
        .filter(|e| **e == Effect::Reload { tab: l })
        .count();
    assert_eq!(reloads, 1);
    Ok(())
}

#[test]
fn float_on_leave_asks_only_when_the_pair_is_left() -> Res<()> {
    let mut w = W::on_with(|f| f.float_on_leave = true)?;
    let c = w.open(C)?;
    let (l, r) = w.split_pages(A, B)?;
    let asked = w.pip_asked().len();
    w.ui("split.focus", json!({ "side": "left" }))?;
    w.ui("split.focus", json!({ "side": "right" }))?;
    w.select(l)?;
    assert_eq!(
        w.pip_asked().len(),
        asked,
        "moving between the panes asks nothing"
    );
    w.select(c)?;
    assert_eq!(w.pip_asked().get(asked..), Some(&[l][..]));
    let _ = r;
    Ok(())
}

#[test]
fn the_flag_off_steps_the_partner_back_and_on_again_wakes_it() -> Res<()> {
    let mut w = W::on()?;
    let (l, r) = w.split_pages(A, B)?;
    w.ui("split.focus", json!({ "side": "left" }))?;
    w.ui(
        "settings.set",
        json!({ "key": "flags.split_view", "value": false }),
    )?;
    assert_eq!((w.life(l)?, w.life(r)?), (Life::Active, Life::Background));
    assert_eq!(w.pair(), None, "nothing shows the pair");
    assert_eq!(w.state().strip.splits.len(), 1, "but the state keeps it");
    unavailable(
        w.ui("split.swap", json!({})),
        "Turn on Split view in Settings > Tabs.",
    )?;
    // Off long enough to sleep.
    w.clock.advance(SLEEP_AFTER);
    w.internal("tabs.tick", json!({}))?;
    assert_eq!(w.life(r)?, Life::Sleeping);
    let before = w.effects();
    w.ui(
        "settings.set",
        json!({ "key": "flags.split_view", "value": true }),
    )?;
    assert!(
        w.effects_since(before)
            .contains(&Effect::RestoreView { tab: r })
    );
    assert_eq!((w.life(l)?, w.life(r)?), (Life::Active, Life::Active));
    assert_eq!(w.pair(), Some((l, r, 500)));
    Ok(())
}

#[test]
fn a_space_left_and_entered_again_takes_the_pair_with_it() -> Res<()> {
    let mut w = W::on_with(|f| f.spaces = true)?;
    let (l, r) = w.split_pages(A, B)?;
    let made = w.ui("space.new", json!({}))?;
    let space: SpaceId = serde_json::from_value(made["space"].clone())?;
    let parked = w
        .state()
        .parked
        .get(&SpaceId::FIRST)
        .ok_or("first space not parked")?;
    for id in [l, r] {
        assert_eq!(
            parked.get(id).map(|t| t.life),
            Some(Life::Background),
            "{id:?}"
        );
    }
    w.clock.advance(SLEEP_AFTER);
    w.internal("tabs.tick", json!({}))?;
    w.ui("space.enter", json!({ "space": SpaceId::FIRST }))?;
    assert_eq!(w.pair(), Some((l, r, 500)));
    assert_eq!((w.life(l)?, w.life(r)?), (Life::Active, Life::Active));
    assert!(w.web.restored.contains(&l) && w.web.restored.contains(&r));
    let _ = space;
    Ok(())
}

// ---- the session (decision 9) ----------------------------------------------------------------------

#[test]
fn a_pair_round_trips_through_the_session_and_wakes_both_pages() -> Res<()> {
    let mut w = W::on()?;
    let first = w.open("https://first.example/")?;
    let private = id_of(&w.ui("tab.new", json!({ "url": C, "private": true }))?)?;
    let bench = id_of(&w.script("tab.new", json!({ "url": "https://bench.example/" }))?)?;
    w.select(first)?;
    w.ui("tab.move", json!({ "id": first.0, "to": 2 }))?;
    assert_eq!(w.ids()[..2], [private, bench]);
    let (l, r) = w.split_pages(A, B)?;
    w.ui("split.resize", json!({ "permille": 650 }))?;
    let _ = (l, r);
    let doc = w.last_session().ok_or("no session written")?;
    // Places among the SAVED tabs: the private and bench tabs before the pair are not counted.
    assert_eq!(doc.tabs.len(), 3);
    let text = serde_json::to_string(&doc)?;
    assert!(
        text.contains(r#""splits":[{"left":1,"right":2,"permille":650}]"#),
        "{text}"
    );
    // A fresh run reads it back: the pair is there, selected, and both pages have a view.
    let mut again = W::on()?;
    again.internal(
        "session.restore",
        json!({ "doc": serde_json::from_str::<Value>(&text)? }),
    )?;
    let (l2, r2, permille) = again.pair().ok_or("no pair restored")?;
    assert_eq!(permille, 650);
    assert_eq!(again.selected(), Some(r2));
    assert_eq!(again.tab(l2)?.host(), Some("a.example"));
    assert_eq!(
        (again.life(l2)?, again.life(r2)?),
        (Life::Active, Life::Active)
    );
    assert_eq!(again.web.created.len(), 2, "one view per page on screen");
    Ok(())
}

#[test]
fn a_private_pair_never_reaches_the_session_and_a_bad_one_is_dropped_on_restore() -> Res<()> {
    let mut w = W::on()?;
    w.open(A)?;
    w.ui(
        "tab.new",
        json!({ "url": "https://secret.example/", "private": true }),
    )?;
    let r = w.split()?;
    w.ui(
        "tab.navigate",
        json!({ "id": r.0, "url": "https://secret-too.example/" }),
    )?;
    assert!(w.pair().is_some());
    let doc = w.last_session().ok_or("no session written")?;
    let text = serde_json::to_string(&doc)?;
    assert!(
        !text.contains("secret") && !text.contains("splits"),
        "{text}"
    );
    // A hand-edited document: out of range, equal, not next to each other, a pin, a dropped
    // neighbour. None comes back; every tab does.
    let doc = json!({
        "version": 1,
        "tabs": [
            { "url": "https://p.example/", "pinned": true },
            { "url": A }, { "url": "javascript:x" }, { "url": B }, { "url": C }
        ],
        "selected": 1,
        "splits": [
            { "left": 0, "right": 1 },
            { "left": 1, "right": 3 },
            { "left": 1, "right": 2 },
            { "left": 3, "right": 3 },
            { "left": 4, "right": 5 }
        ]
    });
    let mut again = W::on()?;
    again.internal("session.restore", json!({ "doc": doc }))?;
    assert_eq!(again.state().strip.tabs.len(), 4);
    assert!(again.state().strip.splits.is_empty());
    assert_eq!(again.web.created.len(), 1);
    Ok(())
}

// ---- the probe ------------------------------------------------------------------------------------

#[test]
fn the_probe_shows_the_pair_on_screen() -> Res<()> {
    let mut w = W::on()?;
    let probe = w.script("window.probe", json!({}))?;
    assert!(probe.get("split").is_none(), "absent without a pair");
    let (l, r) = w.split_pages(A, B)?;
    w.ui("split.resize", json!({ "permille": 400 }))?;
    let probe = w.script("window.probe", json!({}))?;
    assert_eq!(
        probe["split"],
        json!({ "left": l.0, "right": r.0, "permille": 400, "focused": r.0 })
    );
    w.ui(
        "settings.set",
        json!({ "key": "flags.split_view", "value": false }),
    )?;
    let probe = w.script("window.probe", json!({}))?;
    assert!(probe.get("split").is_none(), "absent with the flag off");
    Ok(())
}

// ---- R1 property test ------------------------------------------------------------------------------

/// A small, fixed pseudo-random sequence (xorshift), so a failure is the same on every run.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn below(&mut self, n: usize) -> usize {
        let n = u64::try_from(n.max(1)).unwrap_or(1);
        usize::try_from(self.next() % n).unwrap_or(0)
    }
}

/// About 500 random sequences of split, tab, space, flag and pressure commands. After every step
/// (`W::check`, inside each call): at most two tabs are `Active`, every `Active` tab is on screen,
/// every tab on screen with a view is `Active`, and the state and the web engine agree on the views.
/// Errors the commands answer (a refusal, no pair) are fine; a broken rule is not.
#[test]
fn r1_holds_over_random_sequences() -> Res<()> {
    let mut rng = Rng(0x5EED_1234_ABCD_0001);
    // How many steps ended with two live pages on screen: the test must reach the case it is for.
    let mut two_active = 0_usize;
    for round in 0..500 {
        let mut w = W::on_with(|f| f.spaces = true)?;
        w.open(A)?;
        let steps = 20 + rng.below(20);
        for step in 0..steps {
            let tabs = w.ids();
            let any = |rng: &mut Rng| {
                tabs.get(rng.below(tabs.len()))
                    .map_or(json!(1), |t| json!(t.0))
            };
            let pages = [A, B, C, "https://d.example/", "emblem://history"];
            let (id, params, call) = match rng.below(22) {
                0 => ("split.open", json!({}), Call::ui()),
                1 => {
                    // Split, then give the new page an address: a live pair.
                    if let Err(e) = w.exec("split.open", json!({}), Call::ui())
                        && e.code == ErrorCode::Internal
                    {
                        return Err(format!("round {round} step {step}: split.open: {e:?}").into());
                    }
                    (
                        "tab.navigate",
                        json!({ "url": pages[rng.below(4)] }),
                        Call::ui(),
                    )
                }
                2 => ("split.open", json!({ "tab": any(&mut rng) }), Call::ui()),
                3 => (
                    "split.focus",
                    json!({ "side": (["left", "right", "other"][rng.below(3)]) }),
                    Call::ui(),
                ),
                4 => ("split.swap", json!({}), Call::ui()),
                5 => ("split.separate", json!({}), Call::ui()),
                6 => ("split.closeBoth", json!({}), Call::ui()),
                7 => (
                    "split.resize",
                    json!({ "permille": rng.below(1000) }),
                    Call::ui(),
                ),
                8 => ("tab.select", json!({ "id": any(&mut rng) }), Call::ui()),
                9 => ("split.open", json!({ "tab": any(&mut rng) }), Call::ui()),
                10 => (
                    "tab.new",
                    json!({ "url": pages[rng.below(4)], "private": rng.below(5) == 0 }),
                    Call::ui(),
                ),
                11 => ("tab.close", json!({ "id": any(&mut rng) }), Call::ui()),
                12 => (
                    "tab.navigate",
                    json!({ "id": any(&mut rng), "url": pages[rng.below(5)] }),
                    Call::ui(),
                ),
                13 => (
                    "tab.move",
                    json!({ "id": any(&mut rng), "to": rng.below(tabs.len() + 1) }),
                    Call::ui(),
                ),
                14 => (
                    "tab.pin",
                    json!({ "id": any(&mut rng), "pinned": rng.below(2) == 0 }),
                    Call::ui(),
                ),
                15 => match rng.below(3) {
                    0 => ("tab.reopen", json!({}), Call::ui()),
                    1 => (
                        "tab.closeOthers",
                        json!({ "id": any(&mut rng) }),
                        Call::ui(),
                    ),
                    _ => ("tab.duplicate", json!({}), Call::ui()),
                },
                16 => {
                    w.clock.advance(SLEEP_AFTER);
                    ("tabs.tick", json!({}), Call::internal())
                }
                17 => (
                    "tabs.memoryPressure",
                    json!({ "level": (["normal", "warning", "critical"][rng.below(3)]) }),
                    Call::internal(),
                ),
                18 => {
                    let spaces = w.state().spaces.list().len();
                    if spaces < 3 && rng.below(2) == 0 {
                        ("space.new", json!({}), Call::ui())
                    } else {
                        let space = w
                            .state()
                            .spaces
                            .list()
                            .get(rng.below(spaces))
                            .map_or(SpaceId::FIRST, |s| s.id);
                        ("space.enter", json!({ "space": space }), Call::ui())
                    }
                }
                19 => {
                    let space = w
                        .state()
                        .spaces
                        .list()
                        .get(rng.below(3))
                        .map_or(SpaceId::FIRST, |s| s.id);
                    (
                        "tab.moveToSpace",
                        json!({ "tab": any(&mut rng), "space": space }),
                        Call::ui(),
                    )
                }
                20 => (
                    "settings.set",
                    json!({ "key": "flags.split_view", "value": rng.below(3) != 0 }),
                    Call::ui(),
                ),
                _ => {
                    let id = TabId(u64::try_from(rng.below(12)).unwrap_or(1));
                    if w.state().strip.get(id).is_some_and(|t| t.life.has_view()) {
                        w.web_event(WebEvent::ContentCrashed { tab: id })
                            .map_err(|e| format!("round {round} step {step} crash: {e:?}"))?;
                    }
                    continue;
                }
            };
            if let Err(e) = w.exec(id, params.clone(), call)
                && e.code == ErrorCode::Internal
            {
                return Err(format!("round {round} step {step}: {id} {params}: {e:?}").into());
            }
            if let Some(e) = w.engine.last_effect_errors().first() {
                return Err(
                    format!("round {round} step {step}: {id} {params}: effect {e:?}").into(),
                );
            }
            let active = w
                .state()
                .tabs_everywhere()
                .filter(|t| t.life == Life::Active)
                .count();
            if active == 2 {
                two_active += 1;
            }
        }
    }
    eprintln!("{two_active} steps ended with a live pair on screen");
    assert!(
        two_active > 1_000,
        "only {two_active} steps had a live pair"
    );
    Ok(())
}
