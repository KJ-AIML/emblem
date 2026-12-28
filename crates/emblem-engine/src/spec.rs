//! The type-erased command form (ADR-001 section 5). A command becomes a `CommandSpec` through
//! `spec::<C>()`: the registry holds specs, the engine runs them, and the docs, the script socket
//! and the tests read their schemas and examples.
//!
//! Ported from `talvyn-mesh`'s `mesh-engine/src/spec.rs`, made synchronous (no `BoxFuture`): a
//! `check` function validates params before `run` is called (execute step 5 comes before step 6),
//! and `examples` are carried as JSON.

use emblem_domain::BrowserState;
use emblem_primitives::{DisabledReason, ErrorCode};
use serde_json::Value;

use crate::command::{Access, Command, Example, Kind, Surfaces};
use crate::ctx::Ctx;
use crate::error::EngineError;
use crate::reply::Outcome;

/// Parses the params, runs the command and returns its output as JSON.
pub type RunFn = fn(&mut Ctx<'_>, Value) -> Result<Outcome<Value>, EngineError>;

/// Validates params against the command's `Params` type without running anything.
pub type CheckFn = fn(&Value) -> Result<(), EngineError>;

/// One registered command: its policy (id, kind, access, surfaces, `available`) is read through
/// getters and cannot be changed after `spec::<C>()` made it. The registry hands specs to the
/// engine as they came from the command's own constants, so a crate that builds a registry
/// cannot widen a command's surfaces or drop its gesture requirement (R3, R7) or its test-world
/// gate on the way.
///
/// ```
/// # use emblem_engine::{Access, CmdError, Command, Ctx, Example, Kind, Outcome, Surfaces, spec};
/// # struct Ping;
/// # impl Command for Ping {
/// #     const ID: &'static str = "test.ping";
/// #     const KIND: Kind = Kind::Query;
/// #     const ACCESS: Access = Access::Gesture;
/// #     const SURFACES: Surfaces = Surfaces::UI;
/// #     type Params = ();
/// #     type Output = ();
/// #     fn examples() -> Vec<Example<()>> { vec![Example::ok((), "")] }
/// #     fn run(_: &mut Ctx<'_>, _: ()) -> Result<Outcome<()>, CmdError> { Ok(Outcome::Ready(())) }
/// # }
/// let s = spec::<Ping>();
/// assert_eq!(s.id(), "test.ping");
/// assert_eq!(s.kind(), Kind::Query);
/// assert_eq!(s.access(), Access::Gesture);
/// assert_eq!(s.surfaces(), Surfaces::UI);
/// ```
///
/// The fields are private, so none of them can be assigned from another crate:
///
/// ```compile_fail,E0616
/// # use emblem_engine::{Access, CmdError, Command, Ctx, Example, Kind, Outcome, Surfaces, spec};
/// # struct Ping;
/// # impl Command for Ping {
/// #     const ID: &'static str = "test.ping";
/// #     const KIND: Kind = Kind::Query;
/// #     const ACCESS: Access = Access::Gesture;
/// #     const SURFACES: Surfaces = Surfaces::UI;
/// #     type Params = ();
/// #     type Output = ();
/// #     fn examples() -> Vec<Example<()>> { vec![Example::ok((), "")] }
/// #     fn run(_: &mut Ctx<'_>, _: ()) -> Result<Outcome<()>, CmdError> { Ok(Outcome::Ready(())) }
/// # }
/// let mut s = spec::<Ping>();
/// s.access = Access::Open;
/// ```
///
/// ```compile_fail,E0616
/// # use emblem_engine::{Access, CmdError, Command, Ctx, Example, Kind, Outcome, Surfaces, spec};
/// # struct Ping;
/// # impl Command for Ping {
/// #     const ID: &'static str = "test.ping";
/// #     const KIND: Kind = Kind::Query;
/// #     const ACCESS: Access = Access::Gesture;
/// #     const SURFACES: Surfaces = Surfaces::UI;
/// #     type Params = ();
/// #     type Output = ();
/// #     fn examples() -> Vec<Example<()>> { vec![Example::ok((), "")] }
/// #     fn run(_: &mut Ctx<'_>, _: ()) -> Result<Outcome<()>, CmdError> { Ok(Outcome::Ready(())) }
/// # }
/// let mut s = spec::<Ping>();
/// s.surfaces = Surfaces::UI.union(Surfaces::SCRIPT);
/// ```
///
/// ```compile_fail,E0616
/// # use emblem_engine::{Access, CmdError, Command, Ctx, Example, Kind, Outcome, Surfaces, spec};
/// # struct Ping;
/// # impl Command for Ping {
/// #     const ID: &'static str = "test.ping";
/// #     const KIND: Kind = Kind::Query;
/// #     const ACCESS: Access = Access::Gesture;
/// #     const SURFACES: Surfaces = Surfaces::UI;
/// #     type Params = ();
/// #     type Output = ();
/// #     fn examples() -> Vec<Example<()>> { vec![Example::ok((), "")] }
/// #     fn run(_: &mut Ctx<'_>, _: ()) -> Result<Outcome<()>, CmdError> { Ok(Outcome::Ready(())) }
/// # }
/// let mut s = spec::<Ping>();
/// s.available = |_| Ok(());
/// ```
pub struct CommandSpec {
    id: &'static str,
    kind: Kind,
    access: Access,
    surfaces: Surfaces,
    available: fn(&BrowserState) -> Result<(), DisabledReason>,
    params_schema: fn() -> schemars::Schema,
    output_schema: fn() -> schemars::Schema,
    examples: fn() -> Vec<Example<Value>>,
    pub(crate) check: CheckFn,
    pub(crate) run: RunFn,
    tab_params: std::sync::OnceLock<Vec<String>>,
}

impl std::fmt::Debug for CommandSpec {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CommandSpec")
            .field("id", &self.id)
            .field("kind", &self.kind)
            .field("access", &self.access)
            .field("surfaces", &self.surfaces)
            .field("check", &self.check)
            .field("run", &self.run)
            .finish_non_exhaustive()
    }
}

impl CommandSpec {
    pub fn id(&self) -> &'static str {
        self.id
    }

    pub fn kind(&self) -> Kind {
        self.kind
    }

    pub fn access(&self) -> Access {
        self.access
    }

    pub fn surfaces(&self) -> Surfaces {
        self.surfaces
    }

    /// The command's `available` for this state (execute step 4).
    pub fn is_available(&self, state: &BrowserState) -> Result<(), DisabledReason> {
        (self.available)(state)
    }

    /// The JSON schema of the command's params.
    pub fn params_schema(&self) -> schemars::Schema {
        (self.params_schema)()
    }

    /// The names of the params that are a tab (`TabId`, or none), read from their schema the first
    /// time they are asked for: a download's or a bookmark's `id` is not one. The engine finds the
    /// window a call is about by them (#29).
    pub(crate) fn tab_params(&self) -> &[String] {
        self.tab_params.get_or_init(|| {
            let schema = self.params_schema();
            let is_tab = |v: &Value| v.get("$ref").and_then(Value::as_str) == Some("#/$defs/TabId");
            schema
                .get("properties")
                .and_then(Value::as_object)
                .into_iter()
                .flatten()
                .filter(|(_, v)| {
                    is_tab(v)
                        || v.get("anyOf")
                            .and_then(Value::as_array)
                            .is_some_and(|of| of.iter().any(is_tab))
                })
                .map(|(name, _)| name.clone())
                .collect()
        })
    }

    /// The JSON schema of the command's output.
    pub fn output_schema(&self) -> schemars::Schema {
        (self.output_schema)()
    }

    /// The command's examples, with their params as JSON.
    pub fn examples(&self) -> Vec<Example<Value>> {
        (self.examples)()
    }

    /// Do these params match the command's `Params` type? (execute step 5; also used by the
    /// `commands-complete` gate on every example.)
    pub fn check_params(&self, params: &Value) -> Result<(), EngineError> {
        (self.check)(params)
    }
}

fn run_erased<C: Command>(ctx: &mut Ctx<'_>, v: Value) -> Result<Outcome<Value>, EngineError> {
    let p: C::Params = serde_path_to_error::deserialize(v).map_err(EngineError::bad_params)?;
    let out = C::run(ctx, p)?;
    // A query reads and answers. One that emitted something would change the browser from a
    // call that promised not to, so it is a bug in the command, not a result.
    if C::KIND == Kind::Query && ctx.has_emitted() {
        return Err(EngineError::new(
            ErrorCode::Internal,
            format!("query `{}` emitted an event or an effect", C::ID),
        ));
    }
    match out {
        Outcome::Ready(t) => serde_json::to_value(t).map(Outcome::Ready).map_err(|e| {
            EngineError::new(
                ErrorCode::Internal,
                format!("the output of `{}` is not JSON: {e}", C::ID),
            )
        }),
        Outcome::Pending(id) => Ok(Outcome::Pending(id)),
    }
}

fn check_params<C: Command>(v: &Value) -> Result<(), EngineError> {
    serde_path_to_error::deserialize::<_, C::Params>(v)
        .map(drop)
        .map_err(EngineError::bad_params)
}

fn params_schema<C: Command>() -> schemars::Schema {
    schemars::schema_for!(C::Params)
}

fn output_schema<C: Command>() -> schemars::Schema {
    schemars::schema_for!(C::Output)
}

fn examples_json<C: Command>() -> Vec<Example<Value>> {
    C::examples()
        .into_iter()
        .map(|e| Example {
            params: serde_json::to_value(e.params).unwrap_or(Value::Null),
            expect: e.expect,
            note: e.note,
        })
        .collect()
}

/// The registry entry of command `C`, filled from its constants.
pub fn spec<C: Command>() -> CommandSpec {
    CommandSpec {
        id: C::ID,
        kind: C::KIND,
        access: C::ACCESS,
        surfaces: C::SURFACES,
        available: C::available,
        params_schema: params_schema::<C>,
        output_schema: output_schema::<C>,
        examples: examples_json::<C>,
        check: check_params::<C>,
        run: run_erased::<C>,
        tab_params: std::sync::OnceLock::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command::{CmdError, Expect, Surface};
    use crate::effects::Effect;
    use crate::reply::Wait;
    use emblem_domain::Event;
    use emblem_primitives::{IdGen, Millis, ReplyId, TabId};
    use schemars::JsonSchema;
    use serde::{Deserialize, Serialize};
    use serde_json::json;

    #[derive(Serialize, Deserialize, JsonSchema)]
    #[serde(deny_unknown_fields)]
    struct IdParams {
        id: TabId,
    }

    #[derive(Serialize, JsonSchema)]
    struct Closed {
        closed: bool,
    }

    /// An action that emits one event and one effect and answers at once.
    struct Close;
    impl Command for Close {
        const ID: &'static str = "tab.close";
        const KIND: Kind = Kind::Action;
        const ACCESS: Access = Access::Open;
        const SURFACES: Surfaces = Surfaces::UI.union(Surfaces::SCRIPT);
        type Params = IdParams;
        type Output = Closed;
        fn available(s: &BrowserState) -> Result<(), DisabledReason> {
            if s.world_is_test {
                Ok(())
            } else {
                Err(DisabledReason {
                    code: ErrorCode::Unavailable,
                    message: "only in a test world",
                })
            }
        }
        fn examples() -> Vec<Example<IdParams>> {
            vec![
                Example::ok(IdParams { id: TabId(1) }, "closes tab 1"),
                Example::err(IdParams { id: TabId(0) }, ErrorCode::NotFound, "no tab 0"),
            ]
        }
        fn run(ctx: &mut Ctx<'_>, p: IdParams) -> Result<Outcome<Closed>, CmdError> {
            ctx.emit(Event::TabClosed(p.id));
            ctx.effect(Effect::DestroyView {
                tab: p.id,
                snapshot: false,
            });
            Ok(Outcome::Ready(Closed { closed: true }))
        }
    }

    /// A query that breaks its rule and emits an event.
    struct Peek;
    impl Command for Peek {
        const ID: &'static str = "tab.peek";
        const KIND: Kind = Kind::Query;
        const ACCESS: Access = Access::Open;
        const SURFACES: Surfaces = Surfaces::SCRIPT;
        type Params = ();
        type Output = ();
        fn examples() -> Vec<Example<()>> {
            vec![Example::ok((), "")]
        }
        fn run(ctx: &mut Ctx<'_>, _: ()) -> Result<Outcome<()>, CmdError> {
            ctx.emit(Event::TabClosed(TabId(1)));
            Ok(Outcome::Ready(()))
        }
    }

    /// A query that only reads, and says what it saw.
    struct Count;
    impl Command for Count {
        const ID: &'static str = "tab.count";
        const KIND: Kind = Kind::Query;
        const ACCESS: Access = Access::Open;
        const SURFACES: Surfaces = Surfaces::SCRIPT;
        type Params = ();
        type Output = usize;
        fn examples() -> Vec<Example<()>> {
            vec![Example::ok((), "")]
        }
        fn run(ctx: &mut Ctx<'_>, _: ()) -> Result<Outcome<usize>, CmdError> {
            Ok(Outcome::Ready(ctx.state().strip.tabs.len()))
        }
    }

    /// An action that fails.
    struct Missing;
    impl Command for Missing {
        const ID: &'static str = "tab.missing";
        const KIND: Kind = Kind::Action;
        const ACCESS: Access = Access::Gesture;
        const SURFACES: Surfaces = Surfaces::UI;
        type Params = ();
        type Output = ();
        fn examples() -> Vec<Example<()>> {
            vec![Example::err((), ErrorCode::NotFound, "")]
        }
        fn run(ctx: &mut Ctx<'_>, _: ()) -> Result<Outcome<()>, CmdError> {
            ctx.emit(Event::TabClosed(TabId(1)));
            Err(CmdError::not_found("no such tab"))
        }
    }

    /// An action that answers later.
    struct Sleep;
    impl Command for Sleep {
        const ID: &'static str = "tab.sleep";
        const KIND: Kind = Kind::Action;
        const ACCESS: Access = Access::Open;
        const SURFACES: Surfaces = Surfaces::SCRIPT;
        type Params = ();
        type Output = ();
        fn examples() -> Vec<Example<()>> {
            vec![Example::ok((), "")]
        }
        fn run(ctx: &mut Ctx<'_>, _: ()) -> Result<Outcome<()>, CmdError> {
            let reply = ctx.pending(Wait::Timer);
            ctx.effect(Effect::Timer {
                after_ms: 50,
                reply,
            });
            Ok(Outcome::Pending(reply))
        }
    }

    fn ctx(state: &BrowserState) -> Ctx<'_> {
        Ctx::new(state, Millis(1), Surface::Script, IdGen::new())
    }

    #[test]
    fn a_spec_copies_the_commands_constants() {
        let s = spec::<Close>();
        assert_eq!(s.id(), "tab.close");
        assert_eq!(s.kind(), Kind::Action);
        assert_eq!(s.access(), Access::Open);
        assert_eq!(s.surfaces(), Surfaces::UI | Surfaces::SCRIPT);
        let (m, p) = (spec::<Missing>(), spec::<Peek>());
        assert_eq!((m.kind(), m.access()), (Kind::Action, Access::Gesture));
        assert_eq!(p.kind(), Kind::Query);
        assert!(format!("{s:?}").contains("tab.close"));
    }

    #[test]
    fn available_is_the_commands_own_check() {
        let s = spec::<Close>();
        let mut state = BrowserState::default();
        assert_eq!(
            s.is_available(&state),
            Err(DisabledReason {
                code: ErrorCode::Unavailable,
                message: "only in a test world"
            })
        );
        state.world_is_test = true;
        assert_eq!(s.is_available(&state), Ok(()));
        // The default says yes.
        assert_eq!(
            spec::<Count>().is_available(&BrowserState::default()),
            Ok(())
        );
    }

    #[test]
    fn check_params_accepts_good_params_and_names_the_bad_field() {
        let s = spec::<Close>();
        assert!(s.check_params(&json!({ "id": 3 })).is_ok());

        let wrong_type = s.check_params(&json!({ "id": "x" })).unwrap_err();
        assert_eq!(wrong_type.code, ErrorCode::BadParams);
        assert!(wrong_type.message.contains(" at id"), "{wrong_type}");

        let missing = s.check_params(&json!({})).unwrap_err();
        assert_eq!(missing.code, ErrorCode::BadParams);
        assert!(missing.message.contains("id"), "{missing}");

        // `deny_unknown_fields` on the params type is honoured.
        let extra = s
            .check_params(&json!({ "id": 1, "tenant": 2 }))
            .unwrap_err();
        assert_eq!(extra.code, ErrorCode::BadParams);
        assert!(extra.message.contains("tenant"), "{extra}");

        // A command with no params takes null, not a number.
        let none = spec::<Count>();
        assert!(none.check_params(&json!(null)).is_ok());
        assert_eq!(
            none.check_params(&json!(5)).unwrap_err().code,
            ErrorCode::BadParams
        );
    }

    #[test]
    fn run_parses_runs_and_collects_in_order() {
        let state = BrowserState::default();
        let mut c = ctx(&state);
        let out = (spec::<Close>().run)(&mut c, json!({ "id": 7 })).unwrap();
        assert_eq!(out, Outcome::Ready(json!({ "closed": true })));
        let got = c.finish();
        assert_eq!(got.events, [Event::TabClosed(TabId(7))]);
        assert_eq!(
            got.effects,
            [Effect::DestroyView {
                tab: TabId(7),
                snapshot: false
            }]
        );
    }

    #[test]
    fn run_rejects_bad_params_before_the_command_runs() {
        let state = BrowserState::default();
        let mut c = ctx(&state);
        let e = (spec::<Close>().run)(&mut c, json!({ "id": -1 })).unwrap_err();
        assert_eq!(e.code, ErrorCode::BadParams);
        let got = c.finish();
        assert!(got.events.is_empty() && got.effects.is_empty());
    }

    #[test]
    fn run_turns_a_command_error_into_an_engine_error() {
        let state = BrowserState::default();
        let mut c = ctx(&state);
        let e = (spec::<Missing>().run)(&mut c, json!(null)).unwrap_err();
        assert_eq!(e.code, ErrorCode::NotFound);
        assert_eq!(e.message, "no such tab");
    }

    #[test]
    fn a_pending_outcome_keeps_its_reply_id() {
        let state = BrowserState::default();
        let mut c = ctx(&state);
        let out = (spec::<Sleep>().run)(&mut c, json!(null)).unwrap();
        assert_eq!(out, Outcome::Pending(ReplyId(1)));
        let got = c.finish();
        assert_eq!(got.pendings, [(ReplyId(1), Wait::Timer)]);
        assert_eq!(
            got.effects,
            [Effect::Timer {
                after_ms: 50,
                reply: ReplyId(1)
            }]
        );
    }

    #[test]
    fn a_query_that_emits_is_refused_as_internal() {
        let state = BrowserState::default();
        let mut c = ctx(&state);
        let e = (spec::<Peek>().run)(&mut c, json!(null)).unwrap_err();
        assert_eq!(e.code, ErrorCode::Internal);
        assert!(e.message.contains("tab.peek"), "{e}");
    }

    #[test]
    fn a_query_that_only_reads_answers() {
        let state = BrowserState::default();
        let mut c = ctx(&state);
        let out = (spec::<Count>().run)(&mut c, json!(null)).unwrap();
        assert_eq!(out, Outcome::Ready(json!(0)));
    }

    #[test]
    fn examples_and_schemas_are_json() {
        let s = spec::<Close>();
        let ex = s.examples();
        assert_eq!(ex.len(), 2);
        assert_eq!(ex[0].params, json!({ "id": 1 }));
        assert_eq!(ex[0].expect, Expect::Ok);
        assert_eq!(ex[1].expect, Expect::Err(ErrorCode::NotFound));
        assert_eq!(ex[1].note, "no tab 0");
        // Every example's params pass the spec's own check.
        for e in &ex {
            assert!(s.check_params(&e.params).is_ok(), "{:?}", e.params);
        }

        let params = serde_json::to_value(s.params_schema()).unwrap();
        assert!(params.pointer("/properties/id").is_some(), "{params}");
        let output = serde_json::to_value(s.output_schema()).unwrap();
        assert!(output.pointer("/properties/closed").is_some(), "{output}");
    }
}
