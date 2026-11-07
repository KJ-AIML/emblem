//! `emblem-net` (L5): the only crate that opens a connection (R2). Every request names a
//! `Purpose`, and each purpose has a fixed host rule (`allowed`): a request it does not allow is
//! refused before any connection, with `ErrorCode::EgressDenied`.
//!
//! - `purpose`: `Purpose::{Favicon, Update}`, `allowed` (pure) and the redirect rule;
//! - `fetch`: one blocking GET with an ephemeral agent: no cookies, the system's TLS and trust
//!   store, the pages' own user agent, 8 s for the whole request (body included), no redirect to
//!   another host (an `Update` redirect keeps scheme, host and port and passes `allowed` again),
//!   `max_bytes` enforced while the body is read;
//! - `worker`: `NetWorker`, at most 4 requests at once on its own threads, each answered through
//!   `on_done`. The app owns it and hands each answer to the engine as a `WebEvent`; never on the
//!   main thread, never inside a command.
//!
//! The HTTP client (`ureq`) is RESTRICTED to this crate (gate `layers`).
//! Layer rules: ADR-001 "Crate tree"; checked by `cargo xtask verify` (layers).
//! L5 crates never depend on each other.

mod fetch;
mod purpose;
mod worker;

pub use fetch::{MAX_REDIRECTS, TIMEOUT};
pub use purpose::{Purpose, allowed, redirect_allowed};
pub use worker::{MAX_CONCURRENT, NetDone, NetError, NetRequest, NetWorker};
