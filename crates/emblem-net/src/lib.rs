//! `emblem-net` (L5): the only crate that opens a connection (R2). Every request names a
//! `Purpose`, and each purpose has a fixed host rule (`allowed`): a request it does not allow is
//! refused before any connection, with `ErrorCode::EgressDenied`.
//!
//! - `purpose`: `Purpose::{Favicon, Update}`, `allowed` (pure) and the redirect rule. An icon
//!   must suit the page that declared it: https only for an https page, and a loopback, private or
//!   link-local literal host only for a page on the same kind of address (`Purpose::Favicon`: host
//!   names are not resolved, so a name that points at a private address is not caught);
//! - `fetch`: one blocking GET with an ephemeral agent: no cookies, the system's TLS and trust
//!   store, the pages' own user agent, 8 s for the whole request (body included), no redirect to
//!   another host (an `Update` redirect may stay on the feed host or go to one of its exact
//!   `asset_hosts`, https on 443, at most 3 hops, no loop: `follow_update_redirect`, ADR-008),
//!   `max_bytes` enforced while the body is read;
//!   `fetch_to_file` streams a large body (the update archive) to a new file instead, hashing it as
//!   it arrives, with a total size cap, mode 0600, the partial file removed on any failure, and
//!   10 minutes instead of 8 seconds;
//! - `worker`: `NetWorker`, at most 4 requests at once on its own threads, each answered through
//!   `on_done`, or a job (`run`) that gets a `Fetcher` and does a sequence of requests of its own
//!   (each still under a purpose). The app owns it and hands each answer to the engine as a
//!   `WebEvent`; never on the main thread, never inside a command.
//!
//! The HTTP client (`ureq`) is RESTRICTED to this crate (gate `layers`).
//! Layer rules: ADR-001 "Crate tree"; checked by `cargo xtask verify` (layers).
//! L5 crates never depend on each other.

mod fetch;
mod purpose;
mod worker;

pub use fetch::{FILE_TIMEOUT, FileRequest, MAX_REDIRECTS, Received, TIMEOUT};
pub use purpose::{
    Purpose, RedirectDenied, UPDATE_REDIRECT_STATUSES, UpdateRedirects, allowed,
    follow_update_redirect, redirect_allowed,
};
pub use worker::{Fetcher, MAX_CONCURRENT, NetDone, NetError, NetRequest, NetWorker};
