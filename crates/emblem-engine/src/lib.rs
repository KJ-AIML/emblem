//! `emblem-engine` (L4): the `Command` trait, the `Registry`, `Engine::execute`, surfaces
//! (`Ui`, `Script`, `Internal`), capabilities and the ports (traits only: `WebEngine`, `Host`;
//! later `Vault`, `Net`, `Files`, `Notify`). Commands do no I/O: they return events and effects.
//!
//! So far (the contracts, the engine, and every command up to the field, Shield and page ones):
//! - `engine`: `Engine`, the one entry point. `Engine::execute` runs the steps in a fixed order
//!   (look up, surface, access, available, params, `run` under `catch_unwind`, events to the
//!   state and the store, effects to the web engine) and `Engine::on_web_event` resolves pending
//!   replies and hands the event to `tab.webEvent`;
//! - `cmds`: `cmds::all()`, the groups of commands the registry is built from: `tab.*`,
//!   `tabs.*` (the lifecycle, R1; crash recovery, R5), `window.*`, `session.restore`, `field.*`
//!   (the address field), `shield.*` (the rules), `page.*` and `tab.wait` (what a script reads of
//!   a page, each wait with a timeout);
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

pub mod agent_access;
pub mod cmds;
mod command;
mod ctx;
mod effects;
mod engine;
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
pub use effects::{ClipText, Effect, ImportSource, InspectPanel, SaveKind};
pub use engine::{Engine, INTERNAL_PAGE_REFUSED, READER_VIEW_REFUSED};
pub use error::EngineError;
pub use ports::{
    Authenticator, Capabilities, EngineKind, Host, KeptItem, PickEnd, PipAnswer, Proof, SaveMode,
    SecretBoard, Stopwatch, VaultError, VaultStore, WebEngine, WebError, WebEvent,
};
pub use registry::{Registry, RegistryError};
pub use reply::{Outcome, Wait};
pub use spec::{CheckFn, CommandSpec, RunFn, spec};
