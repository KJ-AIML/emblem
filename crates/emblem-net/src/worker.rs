//! `NetWorker`: a small pool of blocking threads (at most `MAX_CONCURRENT` requests at once) that
//! runs the requests the app hands it and reports each one through `on_done`, and the jobs it
//! hands it (`run`): a closure that gets a `Fetcher` and does its own sequence of requests (the
//! updater's: the feed, its signature, the archive streamed to a file), answering however it likes.
//! A `Fetcher` can only ask for a request that names a purpose, and every one is checked against it
//! before any connection (R2), so a job has no network of its own.
//!
//! An idle worker costs nothing: each thread sleeps in a blocking `recv` until a request comes,
//! nothing polls. The threads end when the `NetWorker` is dropped (after the request each one is
//! running, if any; they are not joined, so a drop never waits for the network).

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};

use emblem_primitives::{ErrorCode, SiteUrl};

use crate::Purpose;
use crate::fetch::{FileRequest, Received, fetch, fetch_to_file};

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
    /// The 8 s budget ran out (`FILE_TIMEOUT` for a download to a file).
    Timeout,
    /// The connection, TLS or the read failed; the text says how.
    Failed(String),
    /// The file could not be created or written (it exists, the disk is full, the folder is not
    /// there); the text is the kind of the I/O error. A download to a file only.
    Disk(String),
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
            | NetError::Failed(_)
            | NetError::Disk(_) => ErrorCode::Unavailable,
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

/// What a job (`NetWorker::run`) asks the network with: the requests of this crate, each under its
/// purpose, each checked by `allowed` before a connection is opened (R2), with the user agent the
/// pool was given. It lives only while the job runs, on a pool thread.
#[derive(Debug)]
pub struct Fetcher<'a> {
    user_agent: &'a str,
}

impl Fetcher<'_> {
    /// One GET with the body in memory (at most `req.max_bytes`); `req.id` is not used.
    pub fn get(&self, req: &NetRequest) -> Result<Vec<u8>, NetError> {
        fetch(req, self.user_agent)
    }

    /// One GET with the body streamed to the new file `req.dest` and hashed as it arrives: never
    /// held whole, capped at `req.max_bytes`, and the file is removed again on any failure.
    pub fn get_to_file(&self, req: &FileRequest) -> Result<Received, NetError> {
        fetch_to_file(req, self.user_agent)
    }
}

/// A closure the pool runs with a `Fetcher`.
type Job = Box<dyn for<'a> FnOnce(&Fetcher<'a>) + Send>;

/// What the pool's queue carries: a request to answer through `on_done`, or a job. The request is
/// boxed so that the two are about the same size (an icon request holds two page URLs).
enum Work {
    Request(Box<NetRequest>),
    Job(Job),
}

/// The pool (see the module docs).
pub struct NetWorker {
    requests: Sender<Work>,
}

/// What every pool thread shares.
struct Pool {
    queue: Mutex<Receiver<Work>>,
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
        let (requests, queue) = channel::<Work>();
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
        let _gone = self.requests.send(Work::Request(Box::new(req)));
    }

    /// Queues `job`, which runs on a pool thread with a `Fetcher` and reports however it likes
    /// (not through `on_done`). It holds one of the pool's places for as long as it runs, like any
    /// request; a panic in it is caught and the thread goes on, so a job that must answer should
    /// not rely on getting to its last line (the caller's own timeout ends a wait). Returns at once.
    pub fn run(&self, job: impl for<'a> FnOnce(&Fetcher<'a>) + Send + 'static) {
        let _gone = self.requests.send(Work::Job(Box::new(job)));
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
        let Ok(work) = next else {
            return;
        };
        match work {
            Work::Request(req) => {
                let result = catch_unwind(AssertUnwindSafe(|| fetch(&req, &pool.user_agent)))
                    .unwrap_or_else(|_| Err(NetError::Failed("the request panicked".to_owned())));
                let done = NetDone { id: req.id, result };
                let _lost = catch_unwind(AssertUnwindSafe(|| (pool.on_done)(done)));
            }
            Work::Job(job) => {
                let fetcher = Fetcher {
                    user_agent: &pool.user_agent,
                };
                let _lost = catch_unwind(AssertUnwindSafe(|| job(&fetcher)));
            }
        }
    }
}
