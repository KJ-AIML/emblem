//! `emblem-testkit` (T): fake engine, fake clock, fake vault, panic hunt. Dev-dependency only.
//!
//! So far:
//! - `FakeClock`, a `Clock` that moves only when a test says so;
//! - `FakeWeb`, a `WebEngine` that records the effects it gets and hands out surfaces;
//! - `FakeHost`, a `Host` that keeps the records and the replies the engine hands it;
//! - `FakeStopwatch`, a `Stopwatch` whose budgets are spent after a count of questions, not by time;
//! - `PanicCmd`, the command `test.panic`, to show that `Engine::execute` survives a panic (R5);
//! - `png_1x1`, a tiny PNG for the tests that need a site icon;
//! - `TestSigner`, a throwaway minisign key made in memory, for the updater's tests (R3);
//! - `FakeVault`, `FakeAuth` and `FakeBoard`, the vault's ports in memory (P4), and the helpers
//!   that build the forms script's `SignIn*` web events.
//!
//! Layer rules: ADR-001 "Crate tree"; checked by `cargo xtask verify` (layers).

pub mod agent_fixtures;
mod fake_clock;
mod fake_host;
mod fake_stopwatch;
mod fake_vault;
mod fake_web;
mod panic_cmd;
mod png;
mod signing;

pub use fake_clock::FakeClock;
pub use fake_host::FakeHost;
pub use fake_stopwatch::FakeStopwatch;
pub use fake_vault::{ANOTHER_COPY, FakeAuth, FakeBoard, FakeVault, VaultCalls};
pub use fake_web::{
    FakeWeb, VaultFillSeen, sign_in_checked, sign_in_field, sign_in_field_left, sign_in_forms_gone,
    sign_in_name, sign_in_refused, sign_in_sent,
};
pub use panic_cmd::PanicCmd;
pub use png::{PNG_1X1, png_1x1};
pub use signing::{TestSigner, secret_key_file_text_for_scan_control};
