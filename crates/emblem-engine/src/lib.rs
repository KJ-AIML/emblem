//! `emblem-engine` (L4): the `Command` trait, the `Registry`, `Engine::execute`, surfaces
//! (`Ui`, `Script`, `Mcp`, `Internal`), capabilities and the ports (traits only: `WebEngine`,
//! `Vault`, `Net`, `Files`, `Notify`). Commands do no IO: they return events and effects.
//!
//! Layer rules: ADR-001 "Crate tree"; checked by `cargo xtask verify` (layers).
