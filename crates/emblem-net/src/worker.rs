//! `NetWorker`: a small pool of blocking threads (at most `MAX_CONCURRENT` requests at once) that
//! runs the requests the app hands it and reports each one through `on_done`.
//!
//! An idle worker costs nothing: each thread sleeps in a blocking `recv` until a request comes,
//! nothing polls. The threads end when the `NetWorker` is dropped (after the request each one is
//! running, if any; they are not joined, so a drop never waits for the network).

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};

use emblem_primitives::{ErrorCode, SiteUrl};

use crate::Purpose;
use crate::fetch::fetch;

/// The most requests that run at the same time (the pool's size).
pub const MAX_CONCURRENT: usize = 4;

/// One request: `id` is the caller's, handed back in `NetDone`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetRequest {
    pub id: u64,
    pub purpose: Purpose,
    pub url: SiteUrl,
    /// The most bytes the body may have; past it the request fails (`NetError::TooLarge`) and
    /// the rest is not read.
    pub max_bytes: usize,
    /// The media types sent in `Accept`.
    pub accept: &'static [&'static str],
}

/// Why a request gave no body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NetError {
    /// R2: the purpose does not allow the URL (no connection was opened), or a redirect went to
    /// another host (or down from `https`).
    Denied,
    /// The body was larger than `max_bytes`.
    TooLarge,
    /// The server answered with this status (not 2xx, or a redirect without a usable
    /// `Location`).
    Status(u16),
    /// More than `fetch::MAX_REDIRECTS` redirects.
    TooManyRedirects,
    /// The 8 s budget ran out.
    Timeout,
    /// The connection, TLS or the read failed; the text says how.
    Failed(String),
}

impl NetError {
    /// The code a caller reports: `EgressDenied` for `Denied`, `Timeout` for `Timeout`,
    /// `Unavailable` for the rest.
    pub fn code(&self) -> ErrorCode {
        match self {
            NetError::Denied => ErrorCode::EgressDenied,
            NetError::Timeout => ErrorCode::Timeout,
            NetError::TooLarge
            | NetError::Status(_)
            | NetError::TooManyRedirects
            | NetError::Failed(_) => ErrorCode::Unavailable,
        }
    }
}

/// What a request came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetDone {
    pub id: u64,
    pub result: Result<Vec<u8>, NetError>,
}

/// The answer callback, shared by the pool's threads. It is `Sync`, so the threads call it side
/// by side: whatever it does with an answer (decoding an icon) is never queued behind another.
type OnDone = dyn Fn(NetDone) + Send + Sync;

/// The pool (see the module docs).
pub struct NetWorker {
    requests: Sender<NetRequest>,
}

/// What every pool thread shares.
struct Pool {
    queue: Mutex<Receiver<NetRequest>>,
    on_done: Box<OnDone>,
    user_agent: String,
}

impl std::fmt::Debug for NetWorker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NetWorker").finish_non_exhaustive()
    }
}

impl NetWorker {
    /// Starts the pool. Every request sends `user_agent` (the app gives it the pages' own,
    /// `user_agent::full`). `on_done` is called once per request, on one of the pool's threads,
    /// possibly on several at once, so it must only hand the answer on (a channel) after any work
    /// of its own. A panic in it, or in a request, is caught: the request is reported `Failed`,
    /// the thread goes on.
    pub fn spawn(
        user_agent: String,
        on_done: impl Fn(NetDone) + Send + Sync + 'static,
    ) -> NetWorker {
        let (requests, queue) = channel::<NetRequest>();
        let pool = Arc::new(Pool {
            queue: Mutex::new(queue),
            on_done: Box::new(on_done),
            user_agent,
        });
        for n in 0..MAX_CONCURRENT {
            let pool = Arc::clone(&pool);
            // A thread that cannot be started leaves a smaller pool; with none, requests wait in
            // the channel and are never answered, which the caller sees as no icon.
            let _started = std::thread::Builder::new()
                .name(format!("emblem-net-{n}"))
                .spawn(move || serve(&pool));
        }
        NetWorker { requests }
    }

    /// Queues `req`; `on_done` hears of it when it is over. Returns at once.
    pub fn fetch(&self, req: NetRequest) {
        // Err only when every thread has ended, which `spawn` never lets happen while `self`
        // lives (they end when `requests` is dropped).
        let _gone = self.requests.send(req);
    }
}

/// A pool thread: one request at a time, until the `NetWorker` is dropped.
fn serve(pool: &Pool) {
    loop {
        // The lock is held only while waiting for the next request; another thread that wants
        // one waits on the lock, and none spins.
        let next = match pool.queue.lock() {
            Ok(queue) => queue.recv(),
            Err(_) => return,
        };
        let Ok(req) = next else {
            return;
        };
        let result = catch_unwind(AssertUnwindSafe(|| fetch(&req, &pool.user_agent)))
            .unwrap_or_else(|_| Err(NetError::Failed("the request panicked".to_owned())));
        let done = NetDone { id: req.id, result };
        let _lost = catch_unwind(AssertUnwindSafe(|| (pool.on_done)(done)));
    }
}
