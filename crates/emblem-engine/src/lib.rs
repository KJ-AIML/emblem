//! `emblem-engine` (L4): the `Command` trait, the `Registry`, `Engine::execute`, surfaces
//! (`Ui`, `Script`, `Internal`), capabilities and the ports (traits only: `WebEngine`, `Host`;
//! later `Vault`, `Net`, `Files`, `Notify`). Commands do no I/O: they return events and effects.
//!
//! So far (the contracts, no commands yet):
//! - `command`: `Command`, `Kind`, `Access`, `Surface`/`Surfaces`, `Call` and the `UserGesture`
//!   token (R7), `Example`, `CmdError`;
//! - `ctx`: `Ctx`, the read-only view of the state that collects a command's events, effects and
//!   pending replies, and `CtxOutput`, what the engine takes from it;
//! - `effects`: `Effect`, what a command asks the web engine and the app to do;
//! - `reply`: `Outcome` (`Ready` or `Pending`) and `Wait`;
//! - `ports`: `WebEngine`, `Host`, `Capabilities`, `WebError`, and `WebEvent`;
//! - `spec` and `registry`: the type-erased `CommandSpec` and the `Registry` that refuses a
//!   duplicate or malformed command id;
//! - `error`: `EngineError`.
//!
//! Layer rules: ADR-001 "Crate tree"; checked by `cargo xtask verify` (layers).

mod command;
mod ctx;
mod effects;
mod error;
mod ports;
mod registry;
mod reply;
mod spec;

#[cfg(test)]
mod fakes;

pub use command::{
    Access, Call, CmdError, Command, Example, Expect, Kind, Surface, Surfaces, UserGesture,
};
pub use ctx::{Ctx, CtxOutput};
pub use effects::Effect;
pub use error::EngineError;
pub use ports::{Capabilities, Host, WebEngine, WebError, WebEvent};
pub use registry::{Registry, RegistryError};
pub use reply::{Outcome, Wait};
pub use spec::{CheckFn, CommandSpec, RunFn, spec};
