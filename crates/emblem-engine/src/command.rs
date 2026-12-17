//! The `Command` trait: what every action of the browser implements (ADR-001 section 5; R7).
//! Ported from `talvyn-mesh`'s `mesh-engine/src/command.rs`, made synchronous: a command does no
//! I/O and never waits, it returns events and effects (`Ctx`) and, when the answer must come
//! later, `Outcome::Pending`.
//!
//! A command is registered through `spec::<C>()` and run by `Engine::execute`, which checks the
//! surface, the access and `available` first. Ids are `<entity>.<verb>` (`Registry::build` refuses
//! any other).

use emblem_domain::BrowserState;
use emblem_primitives::{DisabledReason, ErrorCode};
use schemars::JsonSchema;
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::ctx::Ctx;
use crate::reply::Outcome;

/// What a command does to the world.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    /// Reads the state and answers. It emits no event and no effect: `spec::<C>()` makes the
    /// engine refuse a query that does (`ErrorCode::Internal`), so a read can never change the
    /// browser by mistake.
    Query,
    /// May emit events and effects.
    Action,
}

/// Who may run a command, once its surface is allowed. There is no default: a command without
/// `ACCESS` does not compile.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Access {
    /// Any caller on one of the command's surfaces.
    Open,
    /// R7: the call must carry a `UserGesture`, which only `Call::ui_with_gesture()` makes. A
    /// call without one is `ErrorCode::GestureRequired`.
    Gesture,
}

/// The surface a call arrives on.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Surface {
    /// The window: a click, a menu item, a shortcut.
    Ui,
    /// The script socket (`emblem-bench`, tests, tools).
    Script,
    /// Only the engine and the app's own wiring use it: timers, web events, start-up. No outside
    /// caller can reach a command that is only here, so the script socket must build its calls
    /// with `Call::script()`, never `Call::internal()`.
    Internal,
}

impl Surface {
    const fn bit(self) -> u8 {
        match self {
            Surface::Ui => 0b001,
            Surface::Script => 0b010,
            Surface::Internal => 0b100,
        }
    }
}

/// The set of surfaces a command is exposed on: a `u8` of flags. Combine with `union` (usable in
/// the `const SURFACES` of a command) or `|`:
///
/// ```
/// use emblem_engine::{Surface, Surfaces};
/// const BOTH: Surfaces = Surfaces::UI.union(Surfaces::SCRIPT);
/// assert!(BOTH.contains(Surface::Ui) && BOTH.contains(Surface::Script));
/// assert!(!BOTH.contains(Surface::Internal));
/// assert_eq!(BOTH, Surfaces::UI | Surfaces::SCRIPT);
/// ```
///
/// (A `const` cannot use `|` yet: operator traits are not `const` on stable Rust.)
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Surfaces(u8);

impl Surfaces {
    pub const UI: Surfaces = Surfaces(Surface::Ui.bit());
    pub const SCRIPT: Surfaces = Surfaces(Surface::Script.bit());
    pub const INTERNAL: Surfaces = Surfaces(Surface::Internal.bit());

    /// Both sets together.
    pub const fn union(self, other: Surfaces) -> Surfaces {
        Surfaces(self.0 | other.0)
    }

    /// Is `s` in the set?
    pub const fn contains(self, s: Surface) -> bool {
        self.0 & s.bit() != 0
    }
}

impl std::ops::BitOr for Surfaces {
    type Output = Surfaces;

    fn bitor(self, rhs: Surfaces) -> Surfaces {
        self.union(rhs)
    }
}

/// Proof that a person just did this: a click, a key press. Zero-size, not `Clone`, and with no
/// public constructor: the only way to get one is `Call::ui_with_gesture()`, called by the UI
/// where the event happened (R7). A command that needs one is `Access::Gesture`.
///
/// ```compile_fail,E0624
/// use emblem_engine::UserGesture;
/// // The constructor is `pub(crate)`: no other crate can mint a token.
/// let _ = UserGesture::mint();
/// ```
///
/// ```compile_fail,E0423
/// use emblem_engine::UserGesture;
/// // The field is private, so the struct cannot be built by hand either.
/// let _ = UserGesture(());
/// ```
#[derive(Debug, PartialEq, Eq)]
pub struct UserGesture(());

impl UserGesture {
    /// The one place a token is made. Engine crate only, called by `Call::ui_with_gesture`.
    pub(crate) const fn mint() -> UserGesture {
        UserGesture(())
    }
}

/// One request to run a command: where it comes from, and whether a person just acted.
///
/// The fields are private to the crate, so a caller cannot pair a token with another surface:
/// the constructors are the only way to build a `Call`.
///
/// ```compile_fail,E0451
/// use emblem_engine::{Call, Surface};
/// // A call from the script surface that claims a gesture cannot be written down.
/// let token = Call::ui_with_gesture().gesture;
/// let _ = Call { surface: Surface::Script, gesture: token };
/// ```
///
/// A `Call` is not `Clone`, so one gesture is spent by one call.
#[derive(Debug)]
pub struct Call {
    pub(crate) surface: Surface,
    pub(crate) gesture: Option<UserGesture>,
    /// The approved agent session the call comes from (ADR-010), or `None`.
    pub(crate) agent: Option<crate::agent_access::AgentGrant>,
}

impl Call {
    /// A call from the window with no gesture proof (a menu state refresh, a restored view).
    pub const fn ui() -> Call {
        Call {
            surface: Surface::Ui,
            gesture: None,
            agent: None,
        }
    }

    /// A call from the window, made by a person's click or key press. The UI calls this where it
    /// handles the input event, and nowhere else (R7).
    pub const fn ui_with_gesture() -> Call {
        Call {
            surface: Surface::Ui,
            gesture: Some(UserGesture::mint()),
            agent: None,
        }
    }

    /// A call from the script socket. It never has a gesture.
    pub const fn script() -> Call {
        Call {
            surface: Surface::Script,
            gesture: None,
            agent: None,
        }
    }

    /// A call from the script socket on a connection the person approved as an agent session in
    /// Emblem's own UI (ADR-010). The app makes it, never the script.
    pub const fn script_for_agent(grant: crate::agent_access::AgentGrant) -> Call {
        Call {
            surface: Surface::Script,
            gesture: None,
            agent: Some(grant),
        }
    }

    /// A call from the engine itself.
    pub const fn internal() -> Call {
        Call {
            surface: Surface::Internal,
            gesture: None,
            agent: None,
        }
    }

    pub const fn surface(&self) -> Surface {
        self.surface
    }

    pub const fn gesture(&self) -> Option<&UserGesture> {
        self.gesture.as_ref()
    }

    /// The approved agent session the call comes from, if any.
    pub const fn agent(&self) -> Option<&crate::agent_access::AgentGrant> {
        self.agent.as_ref()
    }
}

/// The expected outcome of an example.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Expect {
    Ok,
    Err(ErrorCode),
}

/// A documented call: docs, the script socket's help, the generic test runner and panic_hunt
/// seeds.
#[derive(Clone, Debug)]
pub struct Example<P> {
    pub params: P,
    pub expect: Expect,
    pub note: &'static str,
}

impl<P> Example<P> {
    /// A call that works.
    pub fn ok(params: P, note: &'static str) -> Self {
        Self {
            params,
            expect: Expect::Ok,
            note,
        }
    }

    /// A call that fails with `code`.
    pub fn err(params: P, code: ErrorCode, note: &'static str) -> Self {
        Self {
            params,
            expect: Expect::Err(code),
            note,
        }
    }
}

/// What `run` returns on failure: a code and a line for developers. `run` never returns
/// `SurfaceDenied` or `GestureRequired`: those are the engine's own checks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CmdError {
    pub code: ErrorCode,
    pub message: String,
}

impl CmdError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    /// The thing the params name does not exist.
    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::NotFound, message)
    }

    /// The params parse but are not acceptable (a value out of range, a tab that cannot do this).
    pub fn bad_params(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::BadParams, message)
    }
}

impl std::fmt::Display for CmdError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for CmdError {}

/// A command: one action of the browser, from a click, a shortcut, a script or a timer.
///
/// `run` is pure and synchronous. It reads `ctx.state()`, and returns events (applied to the
/// state, then persisted) and effects (run through the ports) by calling `ctx.emit` and
/// `ctx.effect`. Register it with `spec::<C>()`.
///
/// A command without `ACCESS` does not compile (default-deny):
///
/// ```compile_fail,E0046
/// use emblem_engine::{CmdError, Command, Ctx, Example, Kind, Outcome, Surfaces};
/// struct NoAccess;
/// impl Command for NoAccess {
///     const ID: &'static str = "test.noAccess";
///     const KIND: Kind = Kind::Query;
///     const SURFACES: Surfaces = Surfaces::UI;
///     type Params = ();
///     type Output = ();
///     fn examples() -> Vec<Example<()>> { vec![Example::ok((), "")] }
///     fn run(_: &mut Ctx<'_>, _: ()) -> Result<Outcome<()>, CmdError> { Ok(Outcome::Ready(())) }
/// }
/// ```
///
/// The same command with `ACCESS` compiles:
///
/// ```
/// use emblem_engine::{Access, CmdError, Command, Ctx, Example, Kind, Outcome, Surfaces};
/// struct Ping;
/// impl Command for Ping {
///     const ID: &'static str = "test.ping";
///     const KIND: Kind = Kind::Query;
///     const ACCESS: Access = Access::Open;
///     const SURFACES: Surfaces = Surfaces::UI.union(Surfaces::SCRIPT);
///     type Params = ();
///     type Output = ();
///     fn examples() -> Vec<Example<()>> { vec![Example::ok((), "")] }
///     fn run(_: &mut Ctx<'_>, _: ()) -> Result<Outcome<()>, CmdError> { Ok(Outcome::Ready(())) }
/// }
/// ```
pub trait Command: 'static {
    /// `<entity>.<verb>`: exactly one dot, a lower-case entity, a camelCase verb, no underscore
    /// (`tab.new`, `tabs.memoryPressure`). `Registry::build` refuses any other id.
    const ID: &'static str;
    const KIND: Kind;
    const ACCESS: Access;
    const SURFACES: Surfaces;
    /// What the caller sends. Use `#[serde(deny_unknown_fields)]`. `Serialize` lets examples and
    /// panic_hunt go through `Engine::execute` as JSON.
    type Params: DeserializeOwned + Serialize + JsonSchema;
    type Output: Serialize + JsonSchema;

    /// Is the command usable right now? Sync, reads the state only.
    fn available(_s: &BrowserState) -> Result<(), DisabledReason> {
        Ok(())
    }

    /// At least one (gate `commands-complete`).
    fn examples() -> Vec<Example<Self::Params>>;

    fn run(ctx: &mut Ctx<'_>, p: Self::Params) -> Result<Outcome<Self::Output>, CmdError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: [Surface; 3] = [Surface::Ui, Surface::Script, Surface::Internal];

    fn members(s: Surfaces) -> Vec<Surface> {
        ALL.into_iter().filter(|x| s.contains(*x)).collect()
    }

    #[test]
    fn each_surface_flag_contains_only_its_surface() {
        assert_eq!(members(Surfaces::UI), [Surface::Ui]);
        assert_eq!(members(Surfaces::SCRIPT), [Surface::Script]);
        assert_eq!(members(Surfaces::INTERNAL), [Surface::Internal]);
    }

    #[test]
    fn union_and_bitor_contain_both_sides() {
        let both = Surfaces::UI | Surfaces::SCRIPT;
        assert_eq!(members(both), [Surface::Ui, Surface::Script]);
        assert_eq!(both, Surfaces::UI.union(Surfaces::SCRIPT));
        assert_eq!(both, Surfaces::SCRIPT | Surfaces::UI);
        let all = both | Surfaces::INTERNAL;
        assert_eq!(members(all), ALL);
        // A set joined with itself, or with a subset, does not change.
        assert_eq!(all | Surfaces::UI, all);
        assert_eq!(Surfaces::UI | Surfaces::UI, Surfaces::UI);
    }

    #[test]
    fn an_empty_set_contains_nothing() {
        assert_eq!(members(Surfaces(0)), []);
    }

    #[test]
    fn surfaces_work_in_a_const() {
        const SCRIPT_AND_INTERNAL: Surfaces = Surfaces::SCRIPT.union(Surfaces::INTERNAL);
        assert_eq!(
            members(SCRIPT_AND_INTERNAL),
            [Surface::Script, Surface::Internal]
        );
    }

    #[test]
    fn call_constructors_set_the_surface_and_only_the_ui_one_has_a_gesture() {
        let ui = Call::ui();
        assert_eq!((ui.surface(), ui.gesture()), (Surface::Ui, None));
        let click = Call::ui_with_gesture();
        assert_eq!(click.surface(), Surface::Ui);
        assert!(click.gesture().is_some());
        let script = Call::script();
        assert_eq!(
            (script.surface(), script.gesture()),
            (Surface::Script, None)
        );
        let internal = Call::internal();
        assert_eq!(
            (internal.surface(), internal.gesture()),
            (Surface::Internal, None)
        );
    }

    #[test]
    fn a_gesture_token_takes_no_space() {
        assert_eq!(std::mem::size_of::<UserGesture>(), 0);
    }

    #[test]
    fn examples_say_what_they_expect() {
        let ok = Example::ok(1, "fine");
        assert_eq!((ok.expect, ok.note), (Expect::Ok, "fine"));
        let err = Example::err(2, ErrorCode::NotFound, "no such tab");
        assert_eq!(err.expect, Expect::Err(ErrorCode::NotFound));
    }

    #[test]
    fn command_errors_carry_code_and_message() {
        let e = CmdError::not_found("no tab 7");
        assert_eq!(
            (e.code, e.message.as_str()),
            (ErrorCode::NotFound, "no tab 7")
        );
        assert_eq!(CmdError::bad_params("x").code, ErrorCode::BadParams);
        assert_eq!(e.to_string(), "not-found: no tab 7");
    }
}
