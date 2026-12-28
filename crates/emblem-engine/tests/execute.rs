//! `Engine::execute` and `Engine::on_web_event`, through the public API only, with the fakes of
//! `emblem-testkit` (an integration test links the same `emblem-engine` the testkit does, which a
//! unit test of the crate would not).
//!
//! The order of `execute` is fixed (ADR-001 section 5): look up, surface, access, available,
//! params, run under `catch_unwind` (R5), events to the state and the store, pendings kept,
//! effects through the web engine.

use std::cell::RefCell;
use std::error::Error;
use std::rc::Rc;
use std::sync::Arc;

use emblem_domain::{BrowserState, Event, Life, Tab};
use emblem_engine::{
    Access, Call, CmdError, Command, CommandSpec, Ctx, Effect, Engine, EngineError, Example, Host,
    Kind, Outcome, Registry, Surface, Surfaces, Wait, WebEngine, WebError, WebEvent, spec,
};
use emblem_primitives::{
    DisabledReason, ErrorCode, Millis, ReplyId, SiteUrl, StoreKey, SurfaceId, TabId,
};
use emblem_store::{Persisted, Record};
use emblem_testkit::{FakeClock, FakeHost, FakeWeb, PanicCmd};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

type Res<T> = Result<T, Box<dyn Error>>;

const ALL: Surfaces = Surfaces::UI
    .union(Surfaces::SCRIPT)
    .union(Surfaces::INTERNAL);
const UI_AND_SCRIPT: Surfaces = Surfaces::UI.union(Surfaces::SCRIPT);

// ---- test commands ---------------------------------------------------------------------------

/// `command! { Name, "entity.verb", Kind, Access, surfaces, Params, Output, |ctx, p| body }`
/// where `body` is the `Result<Outcome<Output>, CmdError>` of `run`. (Braces, so rustfmt leaves
/// the layout alone.) These commands have no examples: only the `commands-complete` gate reads
/// them, and it reads `cmds::all()`.
macro_rules! command {
    ($name:ident, $id:literal, $kind:ident, $access:ident, $surfaces:expr, $params:ty,
     $output:ty, |$ctx:ident, $p:ident| $body:block) => {
        struct $name;
        impl Command for $name {
            const ID: &'static str = $id;
            const KIND: Kind = Kind::$kind;
            const ACCESS: Access = Access::$access;
            const SURFACES: Surfaces = $surfaces;
            type Params = $params;
            type Output = $output;
            fn examples() -> Vec<Example<$params>> {
                Vec::new()
            }
            fn run($ctx: &mut Ctx<'_>, $p: $params) -> Result<Outcome<$output>, CmdError> {
                $body
            }
        }
    };
}

#[derive(Serialize, Deserialize, JsonSchema, Default)]
#[serde(deny_unknown_fields, default)]
struct OpenParams {
    url: Option<String>,
    private: bool,
    background: bool,
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct NParams {
    n: u32,
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct TabParams {
    tab: TabId,
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct WaitParams {
    tab: TabId,
    timeout_ms: u64,
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct WebEventParams {
    event: WebEvent,
}

// Opens a tab, selects it (unless `background`), records a visit when it has a URL and asks for
// its view: the events and the effect that `tab.new` will emit.
command! { OpenTab, "test.open", Action, Open, UI_AND_SCRIPT, OpenParams, TabId, |ctx, p| {
    let id = ctx.next_tab_id();
    let now = ctx.now();
    let url = p
        .url
        .map(|u| SiteUrl::parse(&u).map_err(|e| CmdError::bad_params(e.to_string())))
        .transpose()?;
    let mut tab = Tab::new(id, now);
    tab.private = p.private;
    tab.url.clone_from(&url);
    ctx.emit(Event::TabOpened(tab));
    if !p.background {
        ctx.emit(Event::TabSelected { id, at: now });
    }
    if let Some(url) = url {
        ctx.emit(Event::Visited { tab: id, url, title: "A page".to_owned(), at: now });
    }
    ctx.effect(Effect::CreateView { tab: id, url: None, private: p.private, share_store_with: None, store: StoreKey::World });
    Ok(Outcome::Ready(id))
} }

// Takes ids, emits an event and an effect, then fails: all of it must be dropped.
command! { Fails, "test.fail", Action, Open, ALL, (), (), |ctx, _p| {
    let _ = ctx.next_tab_id();
    let _ = ctx.pending(Wait::Eval(TabId(1)));
    ctx.emit(Event::TabClosed(TabId(1)));
    ctx.effect(Effect::FocusField);
    Err(CmdError::not_found("no tab 7"))
} }

command! { UiOnly, "test.uiOnly", Query, Open, Surfaces::UI, (), (), |_ctx, _p| {
    Ok(Outcome::Ready(()))
} }

// On both surfaces, so a script call gets past the surface check and fails the access check: a
// script never has a gesture.
command! { NeedsGesture, "test.gesture", Query, Gesture, UI_AND_SCRIPT, (), (), |_ctx, _p| {
    Ok(Outcome::Ready(()))
} }

command! { GestureUiOnly, "test.gestureUi", Query, Gesture, Surfaces::UI, (), (), |_ctx, _p| {
    Ok(Outcome::Ready(()))
} }

/// Needs a gesture and is switched off, to show which check comes first.
struct GestureDisabled;
impl Command for GestureDisabled {
    const ID: &'static str = "test.gestureOff";
    const KIND: Kind = Kind::Query;
    const ACCESS: Access = Access::Gesture;
    const SURFACES: Surfaces = Surfaces::UI;
    type Params = ();
    type Output = ();
    fn available(_: &BrowserState) -> Result<(), DisabledReason> {
        Err(DisabledReason {
            code: ErrorCode::Unavailable,
            message: "off",
        })
    }
    fn examples() -> Vec<Example<()>> {
        Vec::new()
    }
    fn run(_: &mut Ctx<'_>, _: ()) -> Result<Outcome<()>, CmdError> {
        Ok(Outcome::Ready(()))
    }
}

/// Switched off, with params that must not be looked at before `available`.
struct Disabled;
impl Command for Disabled {
    const ID: &'static str = "test.disabled";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = ALL;
    type Params = NParams;
    type Output = ();
    fn available(_: &BrowserState) -> Result<(), DisabledReason> {
        Err(DisabledReason {
            code: ErrorCode::Unavailable,
            message: "no kill switch on this engine",
        })
    }
    fn examples() -> Vec<Example<NParams>> {
        Vec::new()
    }
    fn run(ctx: &mut Ctx<'_>, _: NParams) -> Result<Outcome<()>, CmdError> {
        ctx.emit(Event::TabClosed(TabId(1)));
        Ok(Outcome::Ready(()))
    }
}

// Opens a tab with the id `n`, so a run that happened leaves a trace in the state.
command! { Strict, "test.strict", Action, Open, ALL, NParams, u32, |ctx, p| {
    ctx.emit(Event::TabOpened(Tab::new(TabId(u64::from(p.n)), ctx.now())));
    Ok(Outcome::Ready(p.n))
} }

// Three effects and no event.
command! { Burst, "test.burst", Action, Open, ALL, (), (), |ctx, _p| {
    ctx.effect(Effect::FocusField);
    ctx.effect(Effect::Reload { tab: TabId(1) });
    ctx.effect(Effect::Back { tab: TabId(1) });
    Ok(Outcome::Ready(()))
} }

// Panics with a `String`, and with something that is not text.
command! { PanicString, "test.panicString", Action, Open, ALL, (), (), |ctx, _p| {
    ctx.emit(Event::TabClosed(TabId(1)));
    std::panic::resume_unwind(Box::new(String::from("boom 42")))
} }
command! { PanicOther, "test.panicOther", Action, Open, ALL, (), (), |_ctx, _p| {
    std::panic::resume_unwind(Box::new(42_u8))
} }

// An answer that comes later: an `Eval` in the page, resolved by `EvalResult`.
command! { EvalCmd, "test.eval", Action, Open, Surfaces::SCRIPT, TabParams, (), |ctx, p| {
    let reply = ctx.pending(Wait::Eval(p.tab));
    ctx.effect(Effect::Eval { tab: p.tab, script: "1+1".to_owned(), reply, max_units: 16 });
    Ok(Outcome::Pending(reply))
} }

command! { ShotCmd, "test.shot", Action, Open, Surfaces::SCRIPT, TabParams, (), |ctx, p| {
    let reply = ctx.pending(Wait::Eval(p.tab));
    ctx.effect(Effect::Screenshot { tab: p.tab, name: "x.png".to_owned(), reply });
    Ok(Outcome::Pending(reply))
} }

// What `tab.wait` will do: the load of the tab, with a timer on the same reply as its timeout.
command! { WaitLoaded, "test.wait", Action, Open, Surfaces::SCRIPT, WaitParams, (), |ctx, p| {
    let reply = ctx.pending(Wait::Loaded(p.tab));
    ctx.effect(Effect::Timer { after_ms: p.timeout_ms, reply });
    Ok(Outcome::Pending(reply))
} }

// Waits for a timer and nothing else.
command! { Sleep, "test.sleep", Action, Open, Surfaces::SCRIPT, NParams, (), |ctx, p| {
    let reply = ctx.pending(Wait::Timer);
    ctx.effect(Effect::Timer { after_ms: u64::from(p.n), reply });
    Ok(Outcome::Pending(reply))
} }

// A bug: a `Pending` for a reply that was never registered.
command! { BadPending, "test.badPending", Action, Open, ALL, (), (), |ctx, _p| {
    ctx.emit(Event::TabClosed(TabId(1)));
    Ok(Outcome::Pending(ReplyId(999)))
} }

// The internal command that `Engine::on_web_event` hands every event to (Task 13 writes the
// real one).
command! { TabWebEvent, "tab.webEvent", Action, Open, Surfaces::INTERNAL, WebEventParams, (), |ctx, p| {
    if let WebEvent::Title { tab, title } = p.event {
        ctx.emit(Event::TabTitle { id: tab, title });
    }
    Ok(Outcome::Ready(()))
} }

// Closes a tab.
command! { CloseTab, "test.close", Action, Open, ALL, TabParams, (), |ctx, p| {
    ctx.emit(Event::TabClosed(p.tab));
    Ok(Outcome::Ready(()))
} }

/// A bug in a command's `available`: it panics.
struct AvailablePanics;
impl Command for AvailablePanics {
    const ID: &'static str = "test.availablePanics";
    const KIND: Kind = Kind::Query;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = ALL;
    type Params = ();
    type Output = ();
    fn available(_: &BrowserState) -> Result<(), DisabledReason> {
        std::panic::resume_unwind(Box::new("available boom"))
    }
    fn examples() -> Vec<Example<()>> {
        Vec::new()
    }
    fn run(_: &mut Ctx<'_>, _: ()) -> Result<Outcome<()>, CmdError> {
        Ok(Outcome::Ready(()))
    }
}

/// Params whose `Deserialize` panics: reading them is command code too.
#[derive(Serialize, JsonSchema)]
struct Explosive;

impl<'de> Deserialize<'de> for Explosive {
    fn deserialize<D: serde::Deserializer<'de>>(_: D) -> Result<Self, D::Error> {
        std::panic::resume_unwind(Box::new("params boom"))
    }
}

command! { ParamsPanic, "test.paramsPanic", Query, Open, ALL, Explosive, (), |_ctx, _p| {
    Ok(Outcome::Ready(()))
} }

// ---- the rig ---------------------------------------------------------------------------------

fn specs() -> Vec<CommandSpec> {
    vec![
        spec::<OpenTab>(),
        spec::<Fails>(),
        spec::<UiOnly>(),
        spec::<NeedsGesture>(),
        spec::<GestureUiOnly>(),
        spec::<GestureDisabled>(),
        spec::<Disabled>(),
        spec::<Strict>(),
        spec::<Burst>(),
        spec::<PanicCmd>(),
        spec::<PanicString>(),
        spec::<PanicOther>(),
        spec::<EvalCmd>(),
        spec::<ShotCmd>(),
        spec::<WaitLoaded>(),
        spec::<Sleep>(),
        spec::<BadPending>(),
        spec::<CloseTab>(),
        spec::<AvailablePanics>(),
        spec::<ParamsPanic>(),
    ]
}

struct Rig {
    engine: Engine,
    web: FakeWeb,
    host: FakeHost,
}

impl Rig {
    fn new() -> Res<Rig> {
        Rig::with(specs())
    }

    fn with(specs: Vec<CommandSpec>) -> Res<Rig> {
        Ok(Rig {
            engine: Engine::new(
                Registry::build(vec![specs])?,
                BrowserState::default(),
                Arc::new(FakeClock::new(1_000)),
            ),
            web: FakeWeb::new(),
            host: FakeHost::new(),
        })
    }

    fn call(&mut self, id: &str, params: Value, call: Call) -> Result<Outcome<Value>, EngineError> {
        self.engine
            .execute(id, params, call, &mut self.web, &mut self.host)
    }

    fn script(&mut self, id: &str, params: Value) -> Result<Outcome<Value>, EngineError> {
        self.call(id, params, Call::script())
    }

    fn open(&mut self, params: Value) -> Result<TabId, EngineError> {
        match self.script("test.open", params)? {
            Outcome::Ready(v) => serde_json::from_value(v)
                .map_err(|e| EngineError::new(ErrorCode::Internal, e.to_string())),
            Outcome::Pending(_) => Err(EngineError::new(ErrorCode::Internal, "pending")),
        }
    }

    fn event(&mut self, e: WebEvent) -> Result<(), EngineError> {
        self.engine.on_web_event(e, &mut self.web, &mut self.host)
    }

    /// The whole state as text, to show that a call left it as it was.
    fn state_text(&self) -> String {
        format!("{:?}", self.engine.snapshot())
    }

    /// The tab and reply ids the next command would get.
    fn next_ids(&self) -> (TabId, ReplyId) {
        let mut ids = self.engine.snapshot().ids.clone();
        (ids.next_tab(), ids.next_reply())
    }

    fn tab(&self, id: u64) -> Res<&Tab> {
        Ok(self
            .engine
            .snapshot()
            .strip
            .get(TabId(id))
            .ok_or("no such tab")?)
    }
}

fn code<T: std::fmt::Debug>(r: Result<T, EngineError>) -> Res<ErrorCode> {
    Ok(r.err().ok_or("expected an error")?.code)
}

// ---- R5: a panic is an error, not a crash ------------------------------------------------------

#[test]
fn panic_returns_internal_and_state_untouched() -> Res<()> {
    let mut rig = Rig::new()?;
    rig.open(json!({}))?;
    let (state, persisted, applied) = (
        rig.state_text(),
        rig.host.persisted.len(),
        rig.web.applied.len(),
    );
    let next = rig.next_ids();

    // `test.panic` emitted an event, an effect and a pending, and took ids, before it panicked.
    let e = rig.script("test.panic", Value::Null).unwrap_err();
    assert_eq!(e.code, ErrorCode::Internal);
    assert!(e.message.contains("test.panic"), "{e}");

    assert_eq!(rig.state_text(), state, "the state is untouched");
    assert_eq!(rig.host.persisted.len(), persisted);
    assert_eq!(rig.web.applied.len(), applied, "no effect ran");
    assert_eq!(rig.next_ids(), next, "no id was used");
    assert!(
        rig.tab(1).is_ok(),
        "the tab the command tried to close is still there"
    );

    // The app keeps running: the next call works, and gets the id the panic did not use.
    assert_eq!(rig.open(json!({}))?, TabId(2));
    Ok(())
}

#[test]
fn a_panic_message_is_kept_whether_it_is_a_str_a_string_or_neither() -> Res<()> {
    let mut rig = Rig::new()?;
    let e = rig.script("test.panicString", Value::Null).unwrap_err();
    assert_eq!(e.code, ErrorCode::Internal);
    assert!(e.message.contains("boom 42"), "{e}");
    let e = rig.script("test.panicOther", Value::Null).unwrap_err();
    assert_eq!(e.code, ErrorCode::Internal);
    assert!(e.message.contains("test.panicOther"), "{e}");
    Ok(())
}

// ---- the fixed order -----------------------------------------------------------------------

#[test]
fn script_surface_denied_for_ui_only_command() -> Res<()> {
    let mut rig = Rig::new()?;
    let r = rig.script("test.uiOnly", Value::Null);
    let e = r.unwrap_err();
    assert_eq!(e.code, ErrorCode::SurfaceDenied);
    assert!(e.message.contains("test.uiOnly"), "{e}");
    // The same command is fine from the window, and from nowhere else.
    assert!(rig.call("test.uiOnly", Value::Null, Call::ui()).is_ok());
    assert_eq!(
        code(rig.call("test.uiOnly", Value::Null, Call::internal()))?,
        ErrorCode::SurfaceDenied
    );
    Ok(())
}

#[test]
fn gesture_required() -> Res<()> {
    let mut rig = Rig::new()?;
    // The window without a click, and a script (which can never have one), are refused.
    assert_eq!(
        code(rig.call("test.gesture", Value::Null, Call::ui()))?,
        ErrorCode::GestureRequired
    );
    assert_eq!(
        code(rig.script("test.gesture", Value::Null))?,
        ErrorCode::GestureRequired
    );
    // A click is enough.
    assert_eq!(
        rig.call("test.gesture", Value::Null, Call::ui_with_gesture())?,
        Outcome::Ready(Value::Null)
    );
    Ok(())
}

#[test]
fn the_checks_run_in_the_fixed_order() -> Res<()> {
    let mut rig = Rig::new()?;
    // 1. look up
    assert_eq!(
        code(rig.script("test.nope", Value::Null))?,
        ErrorCode::NotFound
    );
    // 2. surface before access: a gesture command that is UI only, called by a script
    assert_eq!(
        code(rig.script("test.gestureUi", Value::Null))?,
        ErrorCode::SurfaceDenied
    );
    // 3. access before available: the person did not click, and the command is off too
    assert_eq!(
        code(rig.call("test.gestureOff", Value::Null, Call::ui()))?,
        ErrorCode::GestureRequired
    );
    assert_eq!(
        code(rig.call("test.gestureOff", Value::Null, Call::ui_with_gesture()))?,
        ErrorCode::Unavailable
    );
    // 4. available before params: the params are wrong and the command is off
    assert_eq!(
        code(rig.script("test.disabled", json!({ "nope": true })))?,
        ErrorCode::Unavailable
    );
    // 5. params
    assert_eq!(
        code(rig.script("test.strict", json!({ "n": "x" })))?,
        ErrorCode::BadParams
    );
    // 6. run
    assert_eq!(
        rig.script("test.strict", json!({ "n": 5 }))?,
        Outcome::Ready(json!(5))
    );
    Ok(())
}

#[test]
fn bad_params_name_the_field_and_run_nothing() -> Res<()> {
    let mut rig = Rig::new()?;
    let state = rig.state_text();
    for bad in [
        json!({ "n": "x" }),
        json!({}),
        json!({ "n": 1, "extra": 2 }),
        json!(3),
    ] {
        let e = rig.script("test.strict", bad.clone()).unwrap_err();
        assert_eq!(e.code, ErrorCode::BadParams, "{bad}");
    }
    let e = rig.script("test.strict", json!({ "n": "x" })).unwrap_err();
    assert!(e.message.contains("n"), "{e}");
    assert_eq!(rig.state_text(), state, "run was never called");
    Ok(())
}

#[test]
fn unavailable_reports_reason() -> Res<()> {
    let mut rig = Rig::new()?;
    let e = rig.script("test.disabled", json!({ "n": 1 })).unwrap_err();
    assert_eq!(e.code, ErrorCode::Unavailable);
    assert_eq!(e.message, "no kill switch on this engine");
    // Nothing ran: the command would have closed tab 1.
    assert!(rig.host.persisted.is_empty() && rig.web.applied.is_empty());
    Ok(())
}

#[test]
fn list_returns_the_ids_on_that_surface_in_registration_order() -> Res<()> {
    let rig = Rig::with(vec![
        spec::<UiOnly>(),
        spec::<OpenTab>(),
        spec::<EvalCmd>(),
        spec::<TabWebEvent>(),
    ])?;
    assert_eq!(rig.engine.list(Surface::Ui), ["test.uiOnly", "test.open"]);
    assert_eq!(rig.engine.list(Surface::Script), ["test.open", "test.eval"]);
    assert_eq!(rig.engine.list(Surface::Internal), ["tab.webEvent"]);
    Ok(())
}

// ---- ids (ruling 1) -------------------------------------------------------------------------

#[test]
fn ids_not_consumed_on_failure() -> Res<()> {
    let mut rig = Rig::new()?;
    let fresh = rig.next_ids();
    assert_eq!(fresh, (TabId(1), ReplyId(1)));

    // A command that took a tab id and a reply id and then failed.
    assert_eq!(
        code(rig.script("test.fail", Value::Null))?,
        ErrorCode::NotFound
    );
    assert_eq!(rig.next_ids(), fresh);
    // A panic, a Pending nobody registered, and every check before `run`.
    assert_eq!(
        code(rig.script("test.panic", Value::Null))?,
        ErrorCode::Internal
    );
    assert_eq!(
        code(rig.script("test.badPending", Value::Null))?,
        ErrorCode::Internal
    );
    assert_eq!(
        code(rig.script("test.strict", json!({ "n": "x" })))?,
        ErrorCode::BadParams
    );
    assert_eq!(
        code(rig.script("test.uiOnly", Value::Null))?,
        ErrorCode::SurfaceDenied
    );
    assert_eq!(rig.next_ids(), fresh);

    // A success keeps what the command took.
    assert_eq!(rig.open(json!({}))?, TabId(1));
    assert_eq!(rig.next_ids(), (TabId(2), ReplyId(1)));
    assert_eq!(rig.open(json!({}))?, TabId(2));
    let Outcome::Pending(r) = rig.script("test.eval", json!({ "tab": 1 }))? else {
        return Err("expected a pending reply".into());
    };
    assert_eq!(r, ReplyId(1));
    assert_eq!(rig.next_ids(), (TabId(3), ReplyId(2)));
    Ok(())
}

// ---- events, then store, then effects ---------------------------------------------------------

/// What happened, across the web engine and the host, in the order it happened.
#[derive(Clone, Default)]
struct Log(Rc<RefCell<Vec<String>>>);

impl Log {
    fn push(&self, line: impl Into<String>) {
        self.0.borrow_mut().push(line.into());
    }

    fn lines(&self) -> Vec<String> {
        self.0.borrow().clone()
    }
}

struct LogWeb(FakeWeb, Log);

impl WebEngine for LogWeb {
    fn capabilities(&self) -> emblem_engine::Capabilities {
        self.0.capabilities()
    }

    fn apply(&mut self, e: &Effect) -> Result<Option<SurfaceId>, WebError> {
        self.1.push(format!("effect {e:?}"));
        self.0.apply(e)
    }
}

struct LogHost(FakeHost, Log);

impl Host for LogHost {
    fn persist(&mut self, p: Persisted<Record>) {
        self.1.push("persist");
        self.0.persist(p);
    }

    fn reply(&mut self, id: ReplyId, v: Result<Value, EngineError>) {
        self.1.push(format!("reply {id:?}"));
        self.0.reply(id, v);
    }
}

#[test]
fn events_applied_before_effects() -> Res<()> {
    let mut rig = Rig::new()?;
    let log = Log::default();
    let mut web = LogWeb(FakeWeb::new(), log.clone());
    let mut host = LogHost(FakeHost::new(), log.clone());

    let out = rig.engine.execute(
        "test.open",
        json!({ "url": "https://example.com/a" }),
        Call::script(),
        &mut web,
        &mut host,
    )?;
    assert_eq!(out, Outcome::Ready(json!(1)));

    // The command emitted TabOpened, TabSelected and Visited, then asked for the view. Each event
    // reached the store (its record is built from the state after the event) before the first
    // effect ran.
    let lines = log.lines();
    let first_effect = lines
        .iter()
        .position(|l| l.starts_with("effect"))
        .ok_or("no effect ran")?;
    let persists = lines.iter().filter(|l| *l == "persist").count();
    assert_eq!(persists, 3, "{lines:?}");
    assert_eq!(first_effect, 3, "every persist comes first: {lines:?}");
    assert!(
        lines[first_effect].starts_with("effect CreateView"),
        "{lines:?}"
    );

    // The view's surface was put in a tab that exists: the TabOpened was applied before the
    // CreateView ran.
    let tab = rig.tab(1)?;
    assert_eq!(tab.surface, Some(SurfaceId(1)));
    assert_eq!(tab.life, Life::Active);

    // The records are what the state looked like after each event: a session with the tab,
    // the session with it selected, and the visit.
    let [
        Record::Session(opened),
        Record::Session(selected),
        Record::Visit { .. },
    ] = host.0.persisted.as_slice()
    else {
        return Err(format!("unexpected records: {:?}", host.0.persisted).into());
    };
    assert_eq!((opened.tabs.len(), opened.selected), (1, None));
    assert_eq!((selected.tabs.len(), selected.selected), (1, Some(0)));
    Ok(())
}

#[test]
fn private_events_not_persisted() -> Res<()> {
    let mut rig = Rig::new()?;
    let page = "https://private.example/secret";
    rig.open(json!({ "url": page, "private": true }))?;
    assert!(rig.host.persisted.is_empty(), "{:?}", rig.host.persisted);
    // The private tab is in the state and has its view; only the disk is spared.
    assert_eq!(rig.web.created, [TabId(1)]);
    assert_eq!(rig.engine.snapshot().history.len(), 0);

    // A normal tab writes its session and its visit.
    rig.open(json!({ "url": "https://example.com/" }))?;
    let kinds: Vec<&str> = rig
        .host
        .persisted
        .iter()
        .map(|r| match r {
            Record::Session(_) => "session",
            Record::Visit { .. } => "visit",
            Record::Settings(_) => "settings",
            Record::Icon { .. } => "icon",
            Record::Download { .. } => "download",
            Record::VisitRemoved { .. } => "visit-removed",
            Record::HistoryCleared { .. } => "history-cleared",
            Record::Bookmarks(_) => "bookmarks",
            Record::CurtainHost { .. } => "curtain",
            Record::SiteZoom { .. } => "site zoom",
            Record::SiteZoomsCleared => "site zooms cleared",
            Record::Spaces(_) => "spaces",
            Record::Profiles(_) => "profiles",
            Record::VaultNever(_) => "vault-never",
        })
        .collect();
    assert_eq!(kinds, ["session", "session", "visit"]);
    let text = format!("{:?}", rig.host.persisted);
    assert!(!text.contains("private.example"), "{text}");
    Ok(())
}

// ---- CreateView gives the tab its surface (ruling 3) ---------------------------------------------

#[test]
fn create_view_records_surface() -> Res<()> {
    let mut rig = Rig::new()?;
    rig.web.next_surface = 7;
    rig.open(json!({}))?;
    rig.open(json!({ "background": true }))?;

    // The selected tab is Active, the other is Background, each with the view it was given.
    let (a, b) = (rig.tab(1)?, rig.tab(2)?);
    assert_eq!((a.life, a.surface), (Life::Active, Some(SurfaceId(7))));
    assert_eq!((b.life, b.surface), (Life::Background, Some(SurfaceId(8))));
    assert_eq!(rig.web.created, [TabId(1), TabId(2)]);
    // TabLife is not a record of the session: nothing extra was persisted for it.
    assert!(
        rig.host
            .persisted
            .iter()
            .all(|r| matches!(r, Record::Session(_)))
    );
    Ok(())
}

#[test]
fn the_engine_makes_no_view_for_an_internal_page() -> Res<()> {
    // `test.open` asks for a view whatever the URL: the engine refuses it for an `emblem://` tab
    // (R1: an internal page never has a view), and says so as an effect error.
    let mut rig = Rig::new()?;
    let out = rig.script("test.open", json!({ "url": "emblem://history" }))?;
    assert_eq!(out, Outcome::Ready(json!(1)));
    assert_eq!(rig.web.applied, []);
    assert_eq!(rig.tab(1)?.surface, None);
    assert_eq!(
        rig.engine
            .last_effect_errors()
            .iter()
            .map(|e| e.code)
            .collect::<Vec<_>>(),
        [ErrorCode::Internal]
    );
    // The refusal says what it is, so a test harness can fail on it.
    assert!(
        rig.engine.last_effect_errors()[0]
            .message
            .starts_with(emblem_engine::INTERNAL_PAGE_REFUSED)
    );
    Ok(())
}

// ---- effect errors (ruling 4) -------------------------------------------------------------------

#[test]
fn effect_error_does_not_undo_state() -> Res<()> {
    let mut rig = Rig::new()?;
    rig.web.fail_next = Some(WebError::new("view gone"));
    let out = rig.script("test.open", json!({ "url": "https://example.com/" }))?;
    assert_eq!(out, Outcome::Ready(json!(1)), "the call still succeeds");

    // The change happened and was persisted; only the view is missing.
    let tab = rig.tab(1)?;
    assert_eq!((tab.life, tab.surface), (Life::Record, None));
    assert_eq!(rig.engine.snapshot().strip.selected, Some(TabId(1)));
    assert_eq!(rig.host.persisted.len(), 3);
    assert!(rig.web.created.is_empty());

    // The error is there to read.
    assert_eq!(
        rig.engine.last_effect_errors(),
        [EngineError::new(ErrorCode::WebEngine, "view gone")]
    );
    // And it is the errors of the last call only.
    rig.script("test.burst", Value::Null)?;
    assert!(rig.engine.last_effect_errors().is_empty());
    Ok(())
}

#[test]
fn a_failed_effect_does_not_stop_the_ones_after_it() -> Res<()> {
    let mut rig = Rig::new()?;
    rig.web.fail_next = Some(WebError::new("no"));
    assert!(rig.script("test.burst", Value::Null).is_ok());
    // All three were tried, in the order the command gave them.
    assert_eq!(
        rig.web.applied,
        [
            Effect::FocusField,
            Effect::Reload { tab: TabId(1) },
            Effect::Back { tab: TabId(1) },
        ]
    );
    assert_eq!(rig.engine.last_effect_errors().len(), 1);
    // A call that fails before it runs clears the list too.
    let _ = rig.script("test.nope", Value::Null);
    assert!(rig.engine.last_effect_errors().is_empty());
    Ok(())
}

#[test]
fn a_failed_eval_effect_fails_its_reply_at_once() -> Res<()> {
    let mut rig = Rig::new()?;
    rig.web.fail_next = Some(WebError::new("no such tab"));
    let Outcome::Pending(r) = rig.script("test.eval", json!({ "tab": 9 }))? else {
        return Err("expected a pending reply".into());
    };
    assert_eq!(
        rig.host.replies,
        [(
            r,
            Err(EngineError::new(ErrorCode::WebEngine, "no such tab"))
        )]
    );
    // It is resolved: a late answer is ignored.
    rig.event(WebEvent::EvalResult {
        reply: r,
        value: Ok("late".to_owned()),
    })?;
    assert_eq!(rig.host.replies.len(), 1);
    Ok(())
}

// ---- pending replies (ruling 5) -----------------------------------------------------------------

#[test]
fn eval_result_resolves_reply() -> Res<()> {
    let mut rig = Rig::new()?;
    let Outcome::Pending(ok) = rig.script("test.eval", json!({ "tab": 1 }))? else {
        return Err("expected a pending reply".into());
    };
    let Outcome::Pending(bad) = rig.script("test.eval", json!({ "tab": 1 }))? else {
        return Err("expected a pending reply".into());
    };
    assert_eq!((ok, bad), (ReplyId(1), ReplyId(2)));
    assert_eq!(
        rig.web.applied,
        [
            Effect::Eval {
                tab: TabId(1),
                script: "1+1".to_owned(),
                reply: ok,
                max_units: 16,
            },
            Effect::Eval {
                tab: TabId(1),
                script: "1+1".to_owned(),
                reply: bad,
                max_units: 16,
            },
        ]
    );
    assert!(
        rig.host.replies.is_empty(),
        "nothing answers before the web engine does"
    );

    rig.event(WebEvent::EvalResult {
        reply: bad,
        value: Err("ReferenceError: x".to_owned()),
    })?;
    rig.event(WebEvent::EvalResult {
        reply: ok,
        value: Ok("2".to_owned()),
    })?;
    assert_eq!(
        rig.host.replies,
        [
            (
                bad,
                Err(EngineError::new(ErrorCode::WebEngine, "ReferenceError: x"))
            ),
            (ok, Ok(json!("2"))),
        ]
    );

    // A second answer for the same reply, and one for a reply nobody waits for, change nothing.
    rig.event(WebEvent::EvalResult {
        reply: ok,
        value: Ok("3".to_owned()),
    })?;
    rig.event(WebEvent::EvalResult {
        reply: ReplyId(77),
        value: Ok("x".to_owned()),
    })?;
    assert_eq!(rig.host.replies.len(), 2);
    Ok(())
}

#[test]
fn screenshot_done_resolves_reply() -> Res<()> {
    let mut rig = Rig::new()?;
    let Outcome::Pending(a) = rig.script("test.shot", json!({ "tab": 1 }))? else {
        return Err("expected a pending reply".into());
    };
    let Outcome::Pending(b) = rig.script("test.shot", json!({ "tab": 1 }))? else {
        return Err("expected a pending reply".into());
    };
    rig.event(WebEvent::ScreenshotDone { reply: a, ok: true })?;
    rig.event(WebEvent::ScreenshotDone {
        reply: b,
        ok: false,
    })?;
    rig.event(WebEvent::ScreenshotDone { reply: a, ok: true })?;
    assert_eq!(rig.host.replies.len(), 2);
    assert_eq!(rig.host.replies[0], (a, Ok(Value::Null)));
    let (id, answer) = &rig.host.replies[1];
    assert_eq!(*id, b);
    assert_eq!(answer.as_ref().unwrap_err().code, ErrorCode::WebEngine);
    Ok(())
}

#[test]
fn an_answer_only_resolves_the_kind_of_wait_it_answers() -> Res<()> {
    let mut rig = Rig::new()?;
    let Outcome::Pending(load) = rig.script("test.wait", json!({ "tab": 1, "timeout_ms": 5 }))?
    else {
        return Err("expected a pending reply".into());
    };
    // An eval answer carrying the id of a load wait is not for it.
    rig.event(WebEvent::EvalResult {
        reply: load,
        value: Ok("x".to_owned()),
    })?;
    rig.event(WebEvent::ScreenshotDone {
        reply: load,
        ok: true,
    })?;
    assert!(rig.host.replies.is_empty());
    rig.event(WebEvent::LoadFinished { tab: TabId(1) })?;
    assert_eq!(rig.host.replies, [(load, Ok(Value::Null))]);
    Ok(())
}

#[test]
fn load_finished_resolves_waits_for_that_tab() -> Res<()> {
    let mut rig = Rig::new()?;
    let wait = |rig: &mut Rig, tab: u64| -> Res<ReplyId> {
        match rig.script("test.wait", json!({ "tab": tab, "timeout_ms": 5_000 }))? {
            Outcome::Pending(r) => Ok(r),
            Outcome::Ready(_) => Err("expected a pending reply".into()),
        }
    };
    let (a, b, c) = (wait(&mut rig, 1)?, wait(&mut rig, 2)?, wait(&mut rig, 1)?);

    rig.event(WebEvent::LoadFinished { tab: TabId(1) })?;
    // Both waits for tab 1, in reply order; the wait for tab 2 is still there.
    assert_eq!(
        rig.host.replies,
        [(a, Ok(Value::Null)), (c, Ok(Value::Null))]
    );

    // The same event again finds nothing to resolve.
    rig.event(WebEvent::LoadFinished { tab: TabId(1) })?;
    assert_eq!(rig.host.replies.len(), 2);

    rig.event(WebEvent::LoadFinished { tab: TabId(2) })?;
    assert_eq!(rig.host.replies.len(), 3);
    assert_eq!(rig.host.replies[2], (b, Ok(Value::Null)));
    Ok(())
}

#[test]
fn timer_after_load_is_ignored() -> Res<()> {
    let mut rig = Rig::new()?;
    let Outcome::Pending(r) = rig.script("test.wait", json!({ "tab": 1, "timeout_ms": 50 }))?
    else {
        return Err("expected a pending reply".into());
    };
    // The command asked for the timer that will be its timeout.
    assert_eq!(
        rig.web.applied,
        [Effect::Timer {
            after_ms: 50,
            reply: r
        }]
    );

    rig.event(WebEvent::LoadFinished { tab: TabId(1) })?;
    rig.event(WebEvent::TimerFired { reply: r })?;
    assert_eq!(
        rig.host.replies,
        [(r, Ok(Value::Null))],
        "the timer came too late to matter"
    );
    Ok(())
}

#[test]
fn timer_before_load_times_out() -> Res<()> {
    let mut rig = Rig::new()?;
    let Outcome::Pending(r) = rig.script("test.wait", json!({ "tab": 1, "timeout_ms": 50 }))?
    else {
        return Err("expected a pending reply".into());
    };
    rig.event(WebEvent::TimerFired { reply: r })?;
    assert_eq!(
        rig.host.replies,
        [(r, Err(EngineError::new(ErrorCode::Timeout, "timed out")))]
    );
    // The load comes after the timeout: nothing left to resolve.
    rig.event(WebEvent::LoadFinished { tab: TabId(1) })?;
    assert_eq!(rig.host.replies.len(), 1);
    Ok(())
}

#[test]
fn a_timer_that_nothing_waits_on_is_what_a_sleep_waits_for() -> Res<()> {
    let mut rig = Rig::new()?;
    let Outcome::Pending(r) = rig.script("test.sleep", json!({ "n": 20 }))? else {
        return Err("expected a pending reply".into());
    };
    rig.event(WebEvent::TimerFired {
        reply: ReplyId(500),
    })?;
    assert!(
        rig.host.replies.is_empty(),
        "a timer nobody asked for is ignored"
    );
    rig.event(WebEvent::TimerFired { reply: r })?;
    assert_eq!(rig.host.replies, [(r, Ok(Value::Null))]);
    Ok(())
}

#[test]
fn a_pending_that_was_not_registered_is_internal() -> Res<()> {
    let mut rig = Rig::new()?;
    let state = rig.state_text();
    let e = rig.script("test.badPending", Value::Null).unwrap_err();
    assert_eq!(e.code, ErrorCode::Internal);
    assert!(e.message.contains("test.badPending"), "{e}");
    assert_eq!(rig.state_text(), state);
    assert!(rig.web.applied.is_empty() && rig.host.persisted.is_empty());
    Ok(())
}

// ---- web events and tab.webEvent ----------------------------------------------------------------

#[test]
fn web_events_go_to_the_internal_command_once_it_is_registered() -> Res<()> {
    let mut specs = specs();
    specs.push(spec::<TabWebEvent>());
    let mut rig = Rig::with(specs)?;
    rig.open(json!({}))?;

    rig.event(WebEvent::Title {
        tab: TabId(1),
        title: "Hello".to_owned(),
    })?;
    assert_eq!(rig.tab(1)?.title, "Hello");

    // Pendings are resolved before the command sees the event, and the command still runs.
    let Outcome::Pending(r) = rig.script("test.wait", json!({ "tab": 1, "timeout_ms": 5 }))? else {
        return Err("expected a pending reply".into());
    };
    rig.event(WebEvent::LoadFinished { tab: TabId(1) })?;
    assert_eq!(rig.host.replies, [(r, Ok(Value::Null))]);

    // Only the engine reaches it: a script gets a refusal.
    assert_eq!(
        code(rig.script(
            "tab.webEvent",
            json!({ "event": { "type": "loadFinished", "tab": 1 } })
        ))?,
        ErrorCode::SurfaceDenied
    );
    Ok(())
}

#[test]
fn without_tab_web_event_a_web_event_only_resolves_pendings() -> Res<()> {
    let mut rig = Rig::new()?;
    rig.open(json!({}))?;
    let state = rig.state_text();
    rig.event(WebEvent::Title {
        tab: TabId(1),
        title: "Hello".to_owned(),
    })?;
    rig.event(WebEvent::ContentCrashed { tab: TabId(1) })?;
    assert_eq!(rig.state_text(), state);
    Ok(())
}

#[test]
fn a_failing_tab_web_event_is_returned() -> Res<()> {
    // The command refuses everything: the error comes back from `on_web_event`.
    command! { Refuses, "tab.webEvent", Action, Open, Surfaces::INTERNAL, WebEventParams, (), |_ctx, _p| {
        Err(CmdError::not_found("no tab"))
    } }
    let mut rig = Rig::with(vec![spec::<Refuses>()])?;
    let e = rig
        .event(WebEvent::LoadFinished { tab: TabId(1) })
        .unwrap_err();
    assert_eq!(e.code, ErrorCode::NotFound);
    Ok(())
}

#[test]
fn the_state_at_a_call_is_the_state_the_clock_dates() -> Res<()> {
    // `Ctx::now` is the engine's clock, read once for the call.
    let clock = Arc::new(FakeClock::new(5_000));
    let mut engine = Engine::new(
        Registry::build(vec![vec![spec::<OpenTab>()]])?,
        BrowserState::default(),
        clock.clone(),
    );
    let (mut web, mut host) = (FakeWeb::new(), FakeHost::new());
    engine.execute("test.open", json!({}), Call::script(), &mut web, &mut host)?;
    clock.advance(10);
    engine.execute("test.open", json!({}), Call::script(), &mut web, &mut host)?;
    let tab = |n| engine.snapshot().strip.get(TabId(n)).map(|t| t.last_used);
    // Tab 1 was last used when tab 2 was selected, tab 2 when it was.
    assert_eq!(tab(1), Some(Millis(5_010)));
    assert_eq!(tab(2), Some(Millis(5_010)));
    Ok(())
}

// ---- fix round 1: R5 for everything the engine calls ---------------------------------------

/// Runs a command that must answer `Pending` and returns the reply id.
fn pending(rig: &mut Rig, id: &str, params: Value) -> Res<ReplyId> {
    match rig.script(id, params)? {
        Outcome::Pending(r) => Ok(r),
        Outcome::Ready(_) => Err("expected a pending reply".into()),
    }
}

#[test]
fn available_panic_returns_internal() -> Res<()> {
    let mut rig = Rig::new()?;
    rig.open(json!({}))?;
    let state = rig.state_text();
    let e = rig.script("test.availablePanics", Value::Null).unwrap_err();
    assert_eq!(e.code, ErrorCode::Internal);
    for part in ["test.availablePanics", "available", "available boom"] {
        assert!(e.message.contains(part), "{part}: {e}");
    }
    assert_eq!(rig.state_text(), state);
    // The app keeps running.
    assert_eq!(rig.open(json!({}))?, TabId(2));
    Ok(())
}

#[test]
fn params_panic_returns_internal() -> Res<()> {
    let mut rig = Rig::new()?;
    let state = rig.state_text();
    let e = rig.script("test.paramsPanic", json!({})).unwrap_err();
    assert_eq!(e.code, ErrorCode::Internal);
    for part in ["test.paramsPanic", "check_params", "params boom"] {
        assert!(e.message.contains(part), "{part}: {e}");
    }
    assert_eq!(rig.state_text(), state);
    Ok(())
}

#[test]
fn web_apply_panic_is_recorded_and_rest_continue() -> Res<()> {
    let mut rig = Rig::new()?;
    // The first of three effects panics: the other two still run, and the call succeeds.
    rig.web.panic_next = true;
    assert_eq!(
        rig.script("test.burst", Value::Null)?,
        Outcome::Ready(Value::Null)
    );
    assert_eq!(
        rig.web.applied,
        [
            Effect::FocusField,
            Effect::Reload { tab: TabId(1) },
            Effect::Back { tab: TabId(1) },
        ]
    );
    let errors = rig.engine.last_effect_errors();
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].code, ErrorCode::Internal);
    assert!(
        errors[0].message.contains("FakeWeb::panic_next"),
        "{}",
        errors[0]
    );

    // Committed, port failed: the events of a command whose `CreateView` panicked are in the state
    // and in the store; the tab just has no view.
    rig.web.panic_next = true;
    rig.open(json!({ "url": "https://example.com/" }))?;
    let tab = rig.tab(1)?;
    assert_eq!((tab.life, tab.surface), (Life::Record, None));
    assert_eq!(rig.host.persisted.len(), 3);
    assert_eq!(rig.engine.last_effect_errors().len(), 1);

    // The engine keeps working.
    rig.open(json!({}))?;
    assert_eq!(rig.tab(2)?.surface, Some(SurfaceId(1)));
    assert!(rig.engine.last_effect_errors().is_empty());
    Ok(())
}

#[test]
fn a_panic_applying_an_eval_fails_its_reply() -> Res<()> {
    let mut rig = Rig::new()?;
    rig.web.panic_next = true;
    let r = pending(&mut rig, "test.eval", json!({ "tab": 1 }))?;
    let [(id, Err(e))] = rig.host.replies.as_slice() else {
        return Err(format!("unexpected replies: {:?}", rig.host.replies).into());
    };
    assert_eq!((*id, e.code), (r, ErrorCode::Internal));
    Ok(())
}

#[test]
fn host_persist_panic_is_recorded() -> Res<()> {
    let mut rig = Rig::new()?;
    rig.host.panic_persist = true;
    // Three events, each with a record: every persist panics, and everything else goes on.
    let out = rig.script("test.open", json!({ "url": "https://example.com/" }))?;
    assert_eq!(out, Outcome::Ready(json!(1)));
    let tab = rig.tab(1)?;
    assert_eq!(
        (tab.life, tab.surface),
        (Life::Active, Some(SurfaceId(1))),
        "the events were applied and the effect ran"
    );
    assert_eq!(rig.engine.snapshot().history.len(), 1);
    assert!(rig.host.persisted.is_empty());
    let errors = rig.engine.last_effect_errors();
    assert_eq!(errors.len(), 3, "{errors:?}");
    for e in errors {
        assert_eq!(e.code, ErrorCode::Internal);
        assert!(e.message.contains("persist"), "{e}");
    }

    // With the host back, records are kept again.
    rig.host.panic_persist = false;
    rig.open(json!({}))?;
    assert!(!rig.host.persisted.is_empty());
    assert!(rig.engine.last_effect_errors().is_empty());
    Ok(())
}

#[test]
fn host_reply_panic_is_recorded() -> Res<()> {
    let mut rig = Rig::new()?;
    let r = pending(&mut rig, "test.wait", json!({ "tab": 1, "timeout_ms": 50 }))?;
    rig.host.panic_reply = true;
    rig.event(WebEvent::LoadFinished { tab: TabId(1) })?;
    let errors = rig.engine.last_effect_errors();
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].code, ErrorCode::Internal);
    assert!(errors[0].message.contains("reply"), "{}", errors[0]);
    // The wait was resolved all the same: the timer finds nothing.
    rig.host.panic_reply = false;
    rig.event(WebEvent::TimerFired { reply: r })?;
    assert!(rig.host.replies.is_empty());
    assert!(
        rig.engine.last_effect_errors().is_empty(),
        "one call's errors only"
    );
    Ok(())
}

// ---- fix round 1: a wait cannot outlive its tab ------------------------------------------------

#[test]
fn tab_close_fails_its_waits() -> Res<()> {
    let mut rig = Rig::new()?;
    rig.open(json!({}))?;
    rig.open(json!({}))?;
    let load1 = pending(&mut rig, "test.wait", json!({ "tab": 1, "timeout_ms": 50 }))?;
    let eval1 = pending(&mut rig, "test.eval", json!({ "tab": 1 }))?;
    let load2 = pending(&mut rig, "test.wait", json!({ "tab": 2, "timeout_ms": 50 }))?;

    rig.script("test.close", json!({ "tab": 1 }))?;
    let closed = || EngineError::new(ErrorCode::NotFound, "tab closed");
    assert_eq!(
        rig.host.replies,
        [(load1, Err(closed())), (eval1, Err(closed()))]
    );

    // What comes later for the closed tab's replies is ignored; tab 2's wait is untouched.
    rig.event(WebEvent::TimerFired { reply: load1 })?;
    rig.event(WebEvent::EvalResult {
        reply: eval1,
        value: Ok("x".to_owned()),
    })?;
    rig.event(WebEvent::LoadFinished { tab: TabId(1) })?;
    assert_eq!(rig.host.replies.len(), 2);
    rig.event(WebEvent::LoadFinished { tab: TabId(2) })?;
    assert_eq!(rig.host.replies[2], (load2, Ok(Value::Null)));
    Ok(())
}

#[test]
fn crash_fails_its_waits() -> Res<()> {
    let mut rig = Rig::new()?;
    let load1 = pending(&mut rig, "test.wait", json!({ "tab": 1, "timeout_ms": 50 }))?;
    let eval1 = pending(&mut rig, "test.eval", json!({ "tab": 1 }))?;
    let load2 = pending(&mut rig, "test.wait", json!({ "tab": 2, "timeout_ms": 50 }))?;

    rig.event(WebEvent::ContentCrashed { tab: TabId(1) })?;
    let crashed = || EngineError::new(ErrorCode::WebEngine, "page crashed");
    assert_eq!(
        rig.host.replies,
        [(load1, Err(crashed())), (eval1, Err(crashed()))]
    );

    // A second crash finds nothing; the other tab's wait is still there.
    rig.event(WebEvent::ContentCrashed { tab: TabId(1) })?;
    assert_eq!(rig.host.replies.len(), 2);
    rig.event(WebEvent::LoadFinished { tab: TabId(2) })?;
    assert_eq!(rig.host.replies[2], (load2, Ok(Value::Null)));
    Ok(())
}

#[test]
fn refused_timeout_timer_fails_reply() -> Res<()> {
    let mut rig = Rig::new()?;
    // The timer is the timeout of a load wait: with no timer the wait could hang for ever.
    rig.web.fail_next = Some(WebError::new("no timers"));
    let r = pending(&mut rig, "test.wait", json!({ "tab": 1, "timeout_ms": 50 }))?;
    let refused = || EngineError::new(ErrorCode::WebEngine, "no timers");
    assert_eq!(rig.host.replies, [(r, Err(refused()))]);
    rig.event(WebEvent::LoadFinished { tab: TabId(1) })?;
    assert_eq!(
        rig.host.replies.len(),
        1,
        "it was resolved: the load finds nothing"
    );

    // A plain sleep as well.
    rig.web.fail_next = Some(WebError::new("no timers"));
    let sleep = pending(&mut rig, "test.sleep", json!({ "n": 5 }))?;
    assert_eq!(rig.host.replies[1], (sleep, Err(refused())));
    Ok(())
}
