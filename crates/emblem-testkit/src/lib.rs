//! `emblem-testkit` (T): fake engine, fake clock, fake vault, panic hunt. Dev-dependency only.
//!
//! So far: `FakeClock`, a `Clock` that moves only when a test says so.
//!
//! Layer rules: ADR-001 "Crate tree"; checked by `cargo xtask verify` (layers).

mod fake_clock;

pub use fake_clock::FakeClock;
