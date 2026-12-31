//! The script socket (ADR-001 F13, R9): how tests, benches and agents drive a running Emblem.
//!
//! **Where and when.** The socket is `<profile>/script.sock`, or `<tmp>/emblem-<world>.sock` when
//! that path is too long for `sun_path` (`emblem_store::script_socket_place`, the rule `emblem-bench`
//! and `emblem-mcp` share). It is opened only in a test world, or on the real world when the person
//! switched `settings.script_socket` on (`allowed`); otherwise it is never created. A stale file
//! is removed before binding, the socket is `chmod 0600` after it, and every connection whose
//! peer is another user (`getpeereid`) is closed before a byte is read. The file is removed when
//! the app quits; a browser killed by a signal (`SIGTERM`, `SIGKILL`) leaves it behind, refusing
//! connections, until the next launch of that world removes it (there is no signal handler).
//!
//! **On Windows** it is a named pipe, `\\.\pipe\emblem-<world>`, for the user running Emblem alone. The
//! table in `script_transport` says what differs; the rest of this page is about both, with "socket"
//! for either.
//!
//! **The folder in `tmp`.** `tmp` is `$TMPDIR` when it is set to an absolute path, else the
//! folder the system names for the user (`emblem_sys_mac::user_temp_dir`); with neither, no socket
//! is opened (never a shared `/tmp`). When the socket goes there, the folder must be a real
//! folder (not a link), owned by us, with mode exactly `0700` (`emblem_store::check_socket_dir`),
//! else no socket is opened and the reason is logged. In the profile folder, the existing rules
//! stand (the folder is the world's own).
//!
//! **Protocol.** Newline-delimited JSON, one request per line and one response line per request:
//! - request `{"id": <u64>, "cmd": "<command id>", "params": {…}}`;
//! - response `{"id": …, "ok": <value>}` or `{"id": …, "err": {"code": "<ErrorCode>", "message":
//!   "…"}}`, with the code of `ErrorCode::as_str`;
//! - a line that is not JSON, or lacks one of the three fields, is answered `bad-params` with
//!   `"id": null`, and the connection stays open;
//! - a request whose params are JSON but cannot become a tree (nested past serde_json's 128 levels,
//!   a number out of range) is answered `bad-params` with the request's own `id` by the router, which
//!   builds the tree on the main thread after it has found the command; a command that is not there
//!   is answered `not-found` before any params are read; the connection stays open;
//! - a line longer than `MAX_LINE` bytes is answered `bad-params` with `"id": null` (it says the
//!   limit), and the connection is closed after that answer, so the client reads why before it
//!   sees the end;
//! - `busy` (code `busy`) says a cap is reached and nothing was run: with `"id": null` as the only
//!   line of a connection that was refused (more than `MAX_CONNECTIONS` are open; the connection
//!   is closed), or with the request's id for a request refused because `MAX_PARKED` requests
//!   already wait for an answer.
//!
//! Responses to one connection come in the order the answers are ready, not the order of the
//! requests: a `tab.wait` answers after a `window.probe` sent after it. Match them by `id`.
//!
//! **A client keeps its side open until its answers come.** When a connection's reader ends (the
//! client closed or shut down its writing side, an oversized line, an error) the requests it still
//! has waiting are dropped (`Router::closed`): a client that sends a command which waits and then
//! closes its writing side gets no answer. Answers that were ready before that are still written.
//!
//! **Threads.** Nothing polls; an idle socket costs no CPU.
//! - The accept thread blocks in `accept`. It checks the peer's uid, refuses the connection beyond
//!   `MAX_CONNECTIONS` with one `busy` line, and starts two threads for each other one.
//! - The reader blocks in `read`, checks each line (`parse_line`: a JSON object with `id`, `cmd` and
//!   `params`, the params kept as text), waits for room (`MAX_IN_FLIGHT`) and hands the request to
//!   the GPUI main thread through `forward` (a `futures` channel in the app). Malformed lines are
//!   answered from here. When it ends it tells the main thread (`Event::Closed`).
//! - The writer blocks on a bounded `std::sync::mpsc` receiver and writes each response line. It ends
//!   when every `Responder` of the connection is gone, or when a write fails (it then closes the
//!   connection).
//! - A connection counts as open until both threads have ended **and every request it queued has been
//!   answered or dropped** (`Slot`, held by its `ConnState`, which every `Request` holds through its
//!   `Responder`), whatever way it ends.
//! - On the main thread, a task (`app::Browser::serve_script`) runs each request with
//!   `Engine::execute(cmd, params, Call::script(), …)` through a `Router`: a `Ready` answer goes
//!   back at once, a `Pending(id)` is parked until the host delivers the answer for `id`
//!   (`replies`: the id is claimed when `execute` returns it, so the answer comes straight to the
//!   router, however many other answers land meanwhile; one that landed before `execute` returned
//!   is the `Ready` answer).
//!
//! **Agent sessions (ADR-010 decision 3).** When a connection is accepted, after the uid check and
//! the cap, the server reads who is on the other end once (`platform::peer_label`: pid, executable
//! path and code signature from the socket's audit token on the Mac) and every request of the
//! connection carries that label. The router puts it in an `agent.requestSession`'s params as
//! `peer`, after taking out any `peer` the client sent, so the approval sheet never shows the
//! client's own word. When the answer to that request is an approved session (`{session, mode}`,
//! session not 0), the router binds `AgentGrant::approved(session, mode)` to the connection, and
//! every later request on it runs with `Call::script_for_agent(grant)`. The grant goes when the
//! connection ends (`closed`), when the person stops the session (`revoke`), or when a new approval
//! on the same connection replaces it. A denial, a timeout and a test world's session (0, `test`)
//! bind nothing.
//!
//! **Caps and bounds.** These are the limits on what the browser holds for the clients of the
//! socket (every one has a test that fails without it, but for one, the transient parse: that the
//! reader builds no tree is by construction, because it scans the line and keeps the text, and a
//! counting allocator needs `unsafe`, which R8 forbids in this crate; the tests show that the text
//! is kept whole and what waits is bounded); the memory they allow is added up where each is named,
//! and the request lines come to 33.5 MiB at most (below):
//! - at most `MAX_CONNECTIONS` (16) open connections;
//! - at most `MAX_IN_FLIGHT` (64) requests *in flight* on one connection: forwarded to the main
//!   thread and not yet answered or dropped (`ConnState`). At that many its reader stops reading until
//!   one is answered, so the client's own writes wait (backpressure). So the queue from the reader
//!   threads to the main thread holds at most 16 x 64 = 1,024 requests, and one connection parks at
//!   most 64 requests. The global cap below can still be filled by one client over several
//!   connections: the same user, accepted. A client that closes with requests still queued does not
//!   free its place for the next one: the place (`Slot`) is given back when the main thread has
//!   answered or dropped the last of them, so a client that connects, sends 64 requests and closes,
//!   again and again, while the main thread lags, is told `busy` after 16 rounds (the arithmetic
//!   below holds for it too: test `a_client_that_recycles_connections...`);
//! - **the bytes of the request lines**: a line is at most `MAX_LINE` (32 KiB) bytes, longer closes the
//!   connection. A request holds its command and its params as the text that came (`Wire::params` is a
//!   `RawValue`: the reader checks that the line is a JSON object with `id`, `cmd` and `params` and
//!   builds no tree, only a scratch stack of one byte for each level of nesting, never more than the
//!   line, with no recursion limit of its own; the router builds the tree for the request that runs,
//!   on the main thread, and drops it with the request), so what waits is counted in bytes, at most
//!   `MAX_LINE` each. Before this, `params`
//!   was a `serde_json::Value`: a line of `[0,0,...]` within the old 1 MiB cap became 18 MiB on a reader
//!   thread and about 35 MiB once copied again, 16 readers at a time (1.29 GiB measured on the parse
//!   alone), and the requests waiting for a slow main thread held the same. Now, on each of the 16
//!   connections: the 64 requests in flight (64 lines), the request the reader has parsed and waits with for
//!   room (one line), and the line being read, which sits in a buffer that may have doubled (two lines)
//!   next to the request made from it (one line), of which the reader keeps only the request while it
//!   waits (`read_loop` drops the line before it waits): in the worst instant 64 + 3 lines. So
//!   `MAX_REQUEST_BYTES` = 16 x (64 + 3) x 32 KiB = 33.5 MiB, held to 64 MiB by a compile-time
//!   assertion, and the largest request a script has a reason to send (`download.startForTest` with
//!   every field at its cap) is 13.4 KiB, 23.7 KiB with every character escaped, so the cap has more
//!   than twice the room the plain one needs and holds the escaped one. The tree built on the main thread for the request that runs is at most
//!   about 18 times its line, 0.6 MiB, and gone when the command has run;
//! - at most `WRITER_QUEUE` (128) answers waiting for one connection's writer, and at most
//!   `MAX_QUEUED_BYTES` (4 MiB) of them per connection and `MAX_QUEUED_BYTES_ALL` (16 MiB) for the
//!   whole process. The line limit alone bounded nothing: an answer can be as long as a page's text,
//!   and 128 answers of a 1 MB page are 128 MB for one client that never reads, 3 GB over 16
//!   connections. (Since Task 17 the engine caps `page.text` at 262,144 UTF-16 units, at most 1.5 MiB
//!   as a line, so a `page.text` answer is always within the connection's budget.) An answer is
//!   charged to its connection and to the process when it is queued (atomic adds, so the main thread
//!   never waits) and given back, exactly once: when the writer takes it off the queue to write it,
//!   or with the queue when the connection ends, or when the queue refuses it. A line being written no
//!   longer counts (Task 17): before, a lone answer over the budget kept its charge until its write
//!   ended, so a small answer queued meanwhile (a client that pipelines a big answer with another
//!   request) was over the budget and closed the connection. An answer that would pass either budget
//!   closes its connection, exactly as a full queue does; one that is the only thing queued for its
//!   connection is accepted whatever its size, so a single big answer still reaches a client that
//!   reads. The worst case: per connection, what is queued (4 MiB, or the one answer that was alone if
//!   it is bigger) plus the one line its writer is writing; for the process, 16 MiB plus, for each of
//!   the 16 connections, one such alone-accepted answer and the line being written (an answer over
//!   4 MiB is not a `page.text` one any more: with `page.text` answers, at most 1.5 MiB each, this is
//!   16 MiB + 16 x 1.5 MiB = 40 MiB, where it was 3 GB). The main thread puts an answer in the queue with
//!   `try_send` and never waits: when the queue is full or a budget is passed the client is not
//!   reading, and its connection is closed (the writer, the reader and a reader waiting for room all
//!   end; the router drops what it parked, as for any closed connection). A reader waiting at
//!   `MAX_IN_FLIGHT` notices a client that has closed when an answer for it is written (or freed): at
//!   the latest when the engine's longest wait, ten minutes, ends;
//! - at most `MAX_PARKED` (256) requests waiting for an answer in the router, counting those whose
//!   connection has closed but whose command still runs in the engine (they cannot be cancelled, and a
//!   client must not be able to pile commands up by reconnecting): such an entry is forgotten when its
//!   answer lands, or after `ORPHAN_TTL` (longer than the longest wait the engine allows). The parked
//!   cap is checked before the command runs. The host holds at most as many claims (`replies`).
//!
//! Every cap is an O(1) check; closing a connection costs O(waiting requests) once.
//!
//! R4 is the engine's: on a real world it hides private tabs from `Call::script()`. Nothing here
//! bypasses it.

use std::collections::HashMap;
use std::io::{self, BufRead as _, BufReader, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError, mpsc};
use std::time::{Duration, Instant};

use emblem_domain::agent_activity::SessionEnd;
use emblem_engine::agent_access::{AgentGrant, AgentMode};
use emblem_engine::cmds::AgentSessionAnswer;
use emblem_engine::{EngineError, Outcome};
use emblem_primitives::{ErrorCode, ReplyId, TabId, World};
use serde::Deserialize;
use serde_json::value::RawValue;
use serde_json::{Value, json};

use crate::script_transport::{Os, Remover, Transport};
use crate::wiring::{AppHost, log};

/// One end of a connection, a listening socket and a user, as this system has them.
pub type Stream = <Os as Transport>::Stream;
pub type Listener = <Os as Transport>::Listener;
pub type User = <Os as Transport>::User;

/// The longest request line, in bytes (the newline not counted): 32 KiB. A longer one is answered
/// `bad-params` and the connection is closed. The biggest request a script has any reason to send is
/// `download.startForTest` with every field at its cap, 13.4 KiB (23.7 KiB with every character
/// escaped as `\uXXXX`), and `tab.new` with the longest address `emblem-mcp` allows is 2 KiB; the
/// cap leaves more than twice the room to the first. It is as high as the bound in
/// `MAX_REQUEST_BYTES` allows: 64 KiB would put the worst case at 67 MiB.
///
/// What it leaves out, said plainly: `settings.setForTest` with a full set of 200 host names
/// (`HOST_SET_MAX` entries, each a valid host of up to 253 bytes: up to 52 KiB) is over it when the
/// names are long, and is answered `bad-params` like any line this long; a realistic set (200 names
/// of about 25 bytes, 6 KiB) fits. The engine's entry length was not lowered to make the worst
/// set fit.
pub const MAX_LINE: usize = 32 * 1024;

/// The most bytes the request lines the socket has read, is parsing or holds can come to, all
/// connections together, whatever a client sends (a connection counts until its last request is
/// answered or dropped, closed or not, `Slot`): on each of `MAX_CONNECTIONS` connections, the
/// `MAX_IN_FLIGHT` requests in flight (each holds its command and its params as the text they came
/// in, at most `MAX_LINE`: `Wire::params` is a `RawValue`, so no JSON tree is built on a reader
/// thread, where a line of `[0,0,...]` would have grown 18 times), plus three more lines: the one
/// the reader is parsing is in a buffer that may have doubled (two lines), next to the request it
/// makes (one). 16 x (64 + 3) x 32 KiB = 33.5 MiB, under the 64 MiB this is held to.
pub const MAX_REQUEST_BYTES: usize = MAX_CONNECTIONS * (MAX_IN_FLIGHT + 3) * MAX_LINE;

// The claim above, checked by the compiler: a cap raised past it does not build.
const _: () = assert!(MAX_REQUEST_BYTES <= 64 << 20);

/// The most connections open at once; the next one is answered `busy` and closed.
pub const MAX_CONNECTIONS: usize = 16;

/// The most requests waiting for an answer at once (see the module docs); the next one is answered
/// `busy` and not run.
pub const MAX_PARKED: usize = 256;

/// The most requests one connection may have in flight: forwarded to the main thread and not yet
/// answered (or dropped). At this many its reader stops reading until one is answered, so the client's
/// own writes wait: that is the backpressure. Parked requests are in flight, so one connection parks
/// at most this many (the global `MAX_PARKED` can still be filled by one client over several
/// connections: the same user, accepted).
pub const MAX_IN_FLIGHT: usize = 64;

/// The most answers one connection may have waiting for its writer, in lines. The main thread puts an
/// answer there with `try_send` and never waits: when the queue is full the client is not reading,
/// and the connection is closed.
pub const WRITER_QUEUE: usize = 128;

/// The most bytes of answers one connection may have waiting for its writer. The queue's line limit
/// alone is no bound on memory (an answer can be as long as a page's text: 128 answers of a 1 MB page
/// are 128 MB), so the bytes are counted too. An answer is charged when it is queued and given back
/// when the writer takes it to write it, or when it is dropped. An answer that would take the connection over this budget closes it,
/// as a full queue does; one that is the only thing queued for its connection is accepted whatever its
/// size, so a single big `page.text` still reaches a client that reads.
pub const MAX_QUEUED_BYTES: usize = 4 << 20;

/// The most bytes of answers waiting for writers, all connections together: the same rule, for the
/// whole process (a connection with nothing queued still gets its first answer in).
pub const MAX_QUEUED_BYTES_ALL: usize = 16 << 20;

/// How long a request whose connection closed still counts toward `MAX_PARKED` when its answer
/// never lands: longer than the longest wait the engine allows (`tab.wait`: ten minutes).
const ORPHAN_TTL: Duration = Duration::from_secs(11 * 60);

/// How long the accept thread waits after `accept` fails (out of file descriptors, say) before it
/// tries again. Only on an error: an idle socket never wakes.
const ACCEPT_BACKOFF: Duration = Duration::from_millis(250);

/// The longest the accept thread waits to write the one `busy` line to a refused connection (the
/// line fits in an empty socket buffer, so this only matters for a broken socket).
const BUSY_WRITE_TIMEOUT: Duration = Duration::from_secs(1);

/// R9: may this world open the socket? A test world always; the real world only when the person
/// switched `settings.script_socket` on.
pub fn allowed(world: &World, script_socket: bool) -> bool {
    world.is_test() || script_socket
}

// ---- the protocol -----------------------------------------------------------------------------

/// One request line, as read. `params` is the text of the value as it came, checked to be JSON
/// but not built into a tree: a line within `MAX_LINE` can be 20 times its size as a
/// `serde_json::Value`, and a request holds its params for as long as it waits for the main
/// thread, so what waits is bounded by bytes (`MAX_REQUEST_BYTES`). The router parses it where the
/// command runs (`Router::handle`).
#[derive(Debug, Clone, Deserialize)]
pub struct Wire {
    pub id: u64,
    pub cmd: String,
    pub params: Box<RawValue>,
}

/// Reads one request line. `Err` is the message of the `bad-params` answer. Memory: the params
/// are copied once (at most the line's own length) and validated without a tree.
pub fn parse_line(line: &[u8]) -> Result<Wire, String> {
    let bad = |e: serde_json::Error| format!("not a request: {e}");
    // An object only: serde would also read a struct from an array.
    if line.iter().find(|b| !b.is_ascii_whitespace()) != Some(&b'{') {
        return Err("not a request: a request is a JSON object {id, cmd, params}".to_owned());
    }
    serde_json::from_slice::<Wire>(line).map_err(bad)
}

/// The response line (without its newline) for request `id`.
pub fn response_line(id: Option<u64>, result: &Result<Value, EngineError>) -> String {
    match result {
        Ok(v) => json!({ "id": id, "ok": v }).to_string(),
        Err(e) => json!({
            "id": id,
            "err": { "code": e.code.as_str(), "message": e.message },
        })
        .to_string(),
    }
}

/// The answer of a connection refused for the cap on connections.
fn busy_connections() -> EngineError {
    EngineError::new(
        ErrorCode::Busy,
        format!("too many connections ({MAX_CONNECTIONS} are open): try again later"),
    )
}

/// The answer of a request refused for the cap on waiting requests.
fn busy_requests() -> EngineError {
    EngineError::new(
        ErrorCode::Busy,
        format!("too many requests are waiting for an answer ({MAX_PARKED}): try again later"),
    )
}

/// What the threads of one connection and the main thread share: how many of its requests are in
/// flight, how many bytes of its answers are queued, and a way to close it from any of them.
pub struct ConnState {
    /// A handle on the socket, to shut it down; `None` in tests that have no socket.
    stream: Option<Stream>,
    in_flight: Mutex<usize>,
    /// Told when an in-flight request ends or the connection is closed.
    freed: Condvar,
    closed: AtomicBool,
    /// Bytes of this connection's answers waiting for its writer (`charge`).
    queued: AtomicUsize,
    /// The same for every connection of the process: one counter that all of them share.
    all: Arc<AtomicUsize>,
    /// The connection's place in the live count (`Live`, the cap on connections). Every request of
    /// the connection holds this state (through its `Responder`), so the place is given back when
    /// the last of them is answered or dropped, not when the two threads end: a client that
    /// connects, sends its requests and closes, again and again, is counted for as long as the
    /// main thread has not dealt with what it queued. `None` in tests that have no socket.
    _slot: Option<Slot>,
}

/// Takes `n` off `counter`, never below zero.
fn give_back(counter: &AtomicUsize, n: usize) {
    // Always `Some`: the closure cannot refuse.
    let _updated = counter.try_update(Ordering::SeqCst, Ordering::SeqCst, |v| {
        Some(v.saturating_sub(n))
    });
}

/// What an answer line is charged to: given back, once, when it is dropped (by the writer as it takes
/// the line to write it, or with the queue when the connection ends, or when a queue that is full or
/// gone refuses the line).
struct Charge {
    conn: Arc<ConnState>,
    bytes: usize,
}

impl Drop for Charge {
    fn drop(&mut self) {
        give_back(&self.conn.queued, self.bytes);
        give_back(&self.conn.all, self.bytes);
    }
}

/// One answer line on its way to a writer: the line, and (for an answer) what it costs.
pub struct Queued {
    pub line: String,
    _charge: Option<Charge>,
    /// The writer closes the connection after it has written this line (the last answer of a
    /// connection that is being closed: a line over `MAX_LINE`).
    then_close: bool,
}

impl Queued {
    /// A line that is not charged (a `bad-params` answer: short, and its sender waits for room).
    fn uncharged(line: String) -> Queued {
        Queued {
            line,
            _charge: None,
            then_close: false,
        }
    }

    /// A line that is not charged and is the last: the writer closes the connection after it, so
    /// the client reads why before it sees the end.
    fn last(line: String) -> Queued {
        Queued {
            then_close: true,
            ..Queued::uncharged(line)
        }
    }
}

impl ConnState {
    fn new(stream: Stream, all: Arc<AtomicUsize>, slot: Slot) -> Arc<ConnState> {
        Arc::new(ConnState {
            stream: Some(stream),
            in_flight: Mutex::new(0),
            freed: Condvar::new(),
            closed: AtomicBool::new(false),
            queued: AtomicUsize::new(0),
            all,
            _slot: Some(slot),
        })
    }

    /// A state with no socket behind it (tests of the router).
    #[cfg(test)]
    pub fn detached() -> Arc<ConnState> {
        ConnState::detached_with(Arc::new(AtomicUsize::new(0)))
    }

    /// `detached` over a process-wide byte counter given (tests that have several connections).
    #[cfg(test)]
    pub fn detached_with(all: Arc<AtomicUsize>) -> Arc<ConnState> {
        Arc::new(ConnState {
            stream: None,
            in_flight: Mutex::new(0),
            freed: Condvar::new(),
            closed: AtomicBool::new(false),
            queued: AtomicUsize::new(0),
            all,
            _slot: None,
        })
    }

    /// Charges `line` to the connection and to the process, as an answer about to be queued. Atomic
    /// adds only: the main thread calls it. Over `MAX_QUEUED_BYTES` for the connection or
    /// `MAX_QUEUED_BYTES_ALL` for the process the charge is undone and the line comes back as the
    /// error, unless it is the only thing queued for the connection (then it is accepted whatever its
    /// size).
    fn charge(self: &Arc<ConnState>, line: String) -> Result<Queued, String> {
        let bytes = line.len();
        let mine = self
            .queued
            .fetch_add(bytes, Ordering::SeqCst)
            .saturating_add(bytes);
        let everyone = self
            .all
            .fetch_add(bytes, Ordering::SeqCst)
            .saturating_add(bytes);
        let alone = mine == bytes;
        if !alone && (mine > MAX_QUEUED_BYTES || everyone > MAX_QUEUED_BYTES_ALL) {
            give_back(&self.queued, bytes);
            give_back(&self.all, bytes);
            return Err(line);
        }
        Ok(Queued {
            line,
            _charge: Some(Charge {
                conn: Arc::clone(self),
                bytes,
            }),
            then_close: false,
        })
    }

    /// How many bytes of this connection's answers are queued.
    #[cfg(test)]
    pub fn queued(&self) -> usize {
        self.queued.load(Ordering::SeqCst)
    }

    /// The reader asks for room for one more request: waits while `MAX_IN_FLIGHT` are in flight,
    /// `false` once the connection is closed.
    fn acquire(&self) -> bool {
        let mut n = self
            .in_flight
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        loop {
            if self.closed.load(Ordering::SeqCst) {
                return false;
            }
            if *n < MAX_IN_FLIGHT {
                *n = n.saturating_add(1);
                return true;
            }
            n = self.freed.wait(n).unwrap_or_else(PoisonError::into_inner);
        }
    }

    /// One request is no longer in flight.
    fn release(&self) {
        {
            let mut n = self
                .in_flight
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            *n = n.saturating_sub(1);
        }
        self.freed.notify_all();
    }

    /// Closes the connection: its socket is shut down (the reader and the writer wake with an end or
    /// an error) and a reader waiting for room is woken. Never waits, so the main thread may call it.
    /// Says whether this call closed it (not an earlier one).
    pub fn close(&self) -> bool {
        let first = !self.closed.swap(true, Ordering::SeqCst);
        if let Some(stream) = &self.stream {
            Os::end(stream);
        }
        // Taking the lock once makes a reader that is about to wait see `closed` or be woken.
        drop(
            self.in_flight
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
        );
        self.freed.notify_all();
        first
    }

    /// Has the connection been closed (`close`)?
    #[cfg(test)]
    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    /// How many requests of the connection are in flight.
    #[cfg(test)]
    pub fn in_flight(&self) -> usize {
        *self
            .in_flight
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

/// Where the answer of one request goes: the writer of its connection. A request is answered
/// once; one that is dropped unanswered (the browser went away with it parked) is answered
/// `internal`, so the client does not wait for ever. While it exists it is one of the connection's
/// requests in flight (`ConnState`).
pub struct Responder {
    id: u64,
    to: mpsc::SyncSender<Queued>,
    conn: Arc<ConnState>,
    answered: bool,
}

impl Responder {
    pub fn new(id: u64, to: mpsc::SyncSender<Queued>, conn: Arc<ConnState>) -> Responder {
        Responder {
            id,
            to,
            conn,
            answered: false,
        }
    }

    /// The connection this request came on (so the router can close it when the person stops its
    /// agent session).
    pub fn conn_state(&self) -> Arc<ConnState> {
        Arc::clone(&self.conn)
    }

    /// Sends the answer. A connection that has closed meanwhile drops it; one whose writer queue is
    /// full, or whose queued answers would pass a byte budget (the client is not reading), is closed,
    /// and the answer dropped: the main thread never waits.
    pub fn answer(mut self, result: Result<Value, EngineError>) {
        self.send(&result, false);
    }

    /// `answer`, and the writer closes the connection once it has written this line (the last
    /// answer of a connection the person stopped: the client reads why before it sees the end).
    pub fn answer_then_close(mut self, result: Result<Value, EngineError>) {
        self.send(&result, true);
    }

    /// The connection is gone: nobody is left to answer, and the `internal` line of a drop has
    /// nowhere to go.
    pub fn abandon(mut self) {
        self.answered = true;
    }

    fn send(&mut self, result: &Result<Value, EngineError>, then_close: bool) {
        self.answered = true;
        let queued = match self.conn.charge(response_line(Some(self.id), result)) {
            Ok(queued) => Queued {
                then_close,
                ..queued
            },
            Err(line) => {
                if self.conn.close() {
                    log(&format!(
                        "script socket: a client is not reading its answers (an answer of {} bytes would pass the {MAX_QUEUED_BYTES} byte budget); closing its connection",
                        line.len()
                    ));
                }
                return;
            }
        };
        // Whatever comes back unqueued is dropped here, which gives its bytes back.
        match self.to.try_send(queued) {
            Ok(()) => {}
            // Only once the writer is gone (the client closed): nobody to tell.
            Err(mpsc::TrySendError::Disconnected(_)) => {}
            Err(mpsc::TrySendError::Full(_)) => {
                if self.conn.close() {
                    log(&format!(
                        "script socket: a client is not reading its answers ({WRITER_QUEUE} wait); closing its connection"
                    ));
                }
            }
        }
    }
}

impl Drop for Responder {
    fn drop(&mut self) {
        if !self.answered {
            self.send(
                &Err(EngineError::new(
                    ErrorCode::Internal,
                    "the browser dropped the request without an answer",
                )),
                false,
            );
        }
        self.conn.release();
    }
}

/// Which connection a request came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ConnId(pub u64);

/// The command an agent starts a session with (ADR-010 decision 3): the router gives it the
/// connection's peer and binds an approved session to the connection.
pub const REQUEST_SESSION: &str = "agent.requestSession";

/// What an agent session's stopped requests are answered (the person pressed **Stop**, or the
/// session's lifetime ended: idle, sleep, a profile switch, quit; ADR-010 decision 3).
pub const AGENT_SESSION_STOPPED: &str = "the person stopped this agent session";

/// What an agent session's stopped requests are answered when Settings › Agent access was turned
/// off (ADR-010 decision 3): the cause, not "the person stopped it".
pub const AGENT_ACCESS_OFF: &str = emblem_engine::cmds::AGENT_ACCESS_OFF;

/// What a session's call is answered when the person used its tab for all of `PERSON_WAIT`: nothing
/// was done. (One that finds the tab free again meanwhile just runs.)
pub const PERSON_IN_TAB: &str = "the person is using this tab, so nothing was done. Work in another tab, or wait and take a new snapshot before you try again";

/// How long a session's call waits for the person to be done with its tab. `emblem-mcp` allows for
/// it on top of the asks a call may lead to (`Limits::held`).
pub const PERSON_WAIT: Duration = Duration::from_secs(60);

/// The calls of an agent session that wait while the person uses the tab: those that would change
/// the page under their hands, or take it away. Reading goes on.
const WAITS_FOR_PERSON: [&str; 8] = [
    "agent.act",
    "agent.fillForm",
    "agent.handleDialog",
    "tab.navigate",
    "tab.back",
    "tab.forward",
    "tab.reload",
    "tab.close",
];

/// Which tab a call of an agent session read or acted on, for its banner (ADR-010 decision 3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Touch {
    /// None: the session start, the capabilities, the window's probe, a failed call.
    Nothing,
    /// The tab the call named (`id`), or the tab `tab.new` opened.
    Tab(TabId),
    /// The selected tab: a tab command that named none (`tab.reload {}`, `page.text {}`).
    Selected,
}

/// The tab a call of `cmd` with `params` touches, before its answer: the tab it names, or the
/// selected one when a tab command names none. `tab.new`'s is its answer (`touch_of_answer`).
pub fn touch_of(cmd: &str, params: &Value) -> Touch {
    match cmd {
        REQUEST_SESSION
        | "agent.requestOrigin"
        | "agent.capabilities"
        | "window.probe"
        | "tab.new" => Touch::Nothing,
        _ => match params.get("id").and_then(Value::as_u64) {
            Some(id) => Touch::Tab(TabId(id)),
            None => Touch::Selected,
        },
    }
}

/// The tab a call touched, once its answer is known: `touch` (from `touch_of`) for a call that
/// worked, the tab `tab.new` answered with, and nothing for a call that failed (it read nothing).
pub fn touch_of_answer(cmd: &str, touch: Touch, answer: &Result<Value, EngineError>) -> Touch {
    let Ok(value) = answer else {
        return Touch::Nothing;
    };
    if cmd == "tab.new" {
        return value
            .get("id")
            .and_then(Value::as_u64)
            .map_or(Touch::Nothing, |id| Touch::Tab(TabId(id)));
    }
    touch
}

/// What the router tells the app about its agent sessions (ADR-010 decision 3): the toolbar's
/// indicator, the tabs' banners and the idle clock follow these.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentNews {
    /// The person approved a session and it is bound to its connection.
    Began {
        session: u64,
        /// The ask it answers (`agent.requestSession`'s reply id), when the answer came later.
        reply: Option<ReplyId>,
        client: String,
        mode: AgentMode,
        once: bool,
        /// The engine gave it Full access (ADR-015).
        full: bool,
    },
    /// A call of `session` started (`Touch::Nothing`: the idle clock starts again) or finished
    /// having read or acted on a tab.
    Called { session: u64, touch: Touch },
    /// The session is over (`why`): its connection closed, the person stopped it, its lifetime
    /// ended, its one call is done (**Allow once**), or a new approval on its connection replaced
    /// it.
    Ended { session: u64, why: SessionEnd },
    /// The connection that asked for a session (the ask `reply`) closed before the person
    /// answered: the sheet need not ask any more.
    AskGone { reply: ReplyId },
}

/// A request on its way to the main thread.
pub struct Request {
    pub conn: ConnId,
    pub cmd: String,
    /// The params as the client wrote them (see `Wire`).
    pub params: Box<RawValue>,
    pub reply: Responder,
    /// Who is on the other end of the connection, read once when it was accepted
    /// (`{pid, path, signing}`, `platform::peer_label`), or `None` where the platform cannot tell.
    /// The router puts it in an `agent.requestSession`'s params in place of anything the client
    /// sent.
    pub peer: Option<Arc<Value>>,
}

/// What the socket's threads tell the main thread, in the order it happened on each connection.
pub enum Event {
    Request(Request),
    /// The connection's reader has ended: no more requests will come from it.
    Closed(ConnId),
}

// ---- the main thread's side -------------------------------------------------------------------

/// What the router runs requests on: the browser in the app, a fake in tests.
pub trait Target {
    /// Is `cmd` a command at all? The router asks before it builds the params tree, and answers an
    /// unknown one `not-found` (the engine's own answer, the same words) without parsing anything.
    fn knows(&self, cmd: &str) -> bool;

    /// `Engine::execute(cmd, params, Call::script(), …)`, or with `Call::script_for_agent(grant)`
    /// when the connection holds an approved agent session (`grant`, from the router; never from
    /// the client).
    ///
    /// A `Pending(id)` is a promise: when the answer for `id` lands, the target hands it to
    /// `Router::deliver` (in the app: the host claims `id` and sends it to the task that owns the
    /// router, `replies::Replies::claim_outcome`). An answer that has landed already is returned
    /// as `Ready` (or an error) instead.
    fn execute(
        &mut self,
        cmd: &str,
        params: Value,
        grant: Option<AgentGrant>,
    ) -> Result<Outcome<Value>, EngineError>;
    /// Does the person use the page of `tab` now (`person::Person`)? What a session would do there
    /// waits.
    fn person_uses(&self, _tab: TabId) -> bool {
        false
    }
}

/// What the app's browser gives the router (`app::ScriptRun`), apart from the window: run a command as
/// a script, and hold the host where answers land. The router's target over it is `Hosted`, which is
/// the app's glue and is tested without a window.
pub trait Runs {
    /// Is `cmd` a command of the engine's registry (`Engine::knows`)?
    fn knows(&self, cmd: &str) -> bool;
    /// `Engine::execute(cmd, params, Call::script(), …)`, or `Call::script_for_agent(grant)` with a
    /// grant (and what the browser settles after it).
    fn run(
        &mut self,
        cmd: &str,
        params: Value,
        grant: Option<AgentGrant>,
    ) -> Result<Outcome<Value>, EngineError>;
    /// The host the engine's answers land in.
    fn host(&mut self) -> &mut AppHost;
    /// Does the person use the page of `tab` now?
    fn person_uses(&self, _tab: TabId) -> bool {
        false
    }
}

/// The router's `Target` over anything that `Runs`: the command runs, then a `Pending` id is claimed in
/// the host for the router (its answer comes to the router's inbox, never the ring), or is already the
/// answer if it landed before `run` returned (`AppHost::claim_outcome`).
pub struct Hosted<R>(pub R);

impl<R: Runs> Target for Hosted<R> {
    fn knows(&self, cmd: &str) -> bool {
        self.0.knows(cmd)
    }

    fn execute(
        &mut self,
        cmd: &str,
        params: Value,
        grant: Option<AgentGrant>,
    ) -> Result<Outcome<Value>, EngineError> {
        let out = self.0.run(cmd, params, grant);
        self.0.host().claim_outcome(out)
    }

    fn person_uses(&self, tab: TabId) -> bool {
        self.0.person_uses(tab)
    }
}

/// A request waiting for its answer.
struct Parked {
    conn: ConnId,
    reply: Responder,
    /// An `agent.requestSession`: an approved answer binds the session to `conn`, with the client's
    /// name it asked with.
    binds: Option<String>,
    /// The agent session this call ran under, what it touches, and whether it is that session's
    /// one call (**Allow once**).
    call: Option<SessionCall>,
}

/// A session's call that has not run: the person uses its tab (`WAITS_FOR_PERSON`).
struct Waits {
    conn: ConnId,
    tab: TabId,
    cmd: String,
    params: Value,
    reply: Responder,
    since: Instant,
}

/// A call that ran under an agent session (`Router::handle`).
#[derive(Debug, Clone)]
struct SessionCall {
    session: u64,
    cmd: String,
    touch: Touch,
    /// The session's one call (**Allow once**): it ends when this call's answer goes.
    last: bool,
}

/// An agent session bound to a connection.
struct Session {
    grant: AgentGrant,
    /// **Allow once**: the first call after the approval spends it.
    once: bool,
    /// That call has started: no later call gets the grant.
    spent: bool,
    /// The connection, to close it when the person stops the session.
    conn: Arc<ConnState>,
}

/// The requests waiting for a `Pending` answer, by reply id (see the module docs for the caps).
pub struct Router {
    parked: HashMap<ReplyId, Parked>,
    /// The approved agent session of each connection (ADR-010 decision 3): bound when the answer
    /// to that connection's `agent.requestSession` is an approval, dropped when the connection
    /// ends (`closed`) or the session is stopped (`revoke`). Every request on the connection runs
    /// with it (`Target::execute`'s `grant`).
    sessions: HashMap<ConnId, Session>,
    /// The calls that wait for the person to be done with their tab, in the order they came.
    waits: Vec<Waits>,
    /// What happened to the sessions since the app last looked (`take_news`).
    news: Vec<AgentNews>,
    /// The requests whose connection closed, by reply id, with when: their command still runs in
    /// the engine, so they count toward `MAX_PARKED` until the answer lands or `orphan_ttl` passes.
    orphans: HashMap<ReplyId, Instant>,
    orphan_ttl: Duration,
    /// How many params trees `handle` has built (one for each request that runs): for tests.
    #[cfg(test)]
    trees: usize,
}

impl Default for Router {
    fn default() -> Router {
        Router::with_orphan_ttl(ORPHAN_TTL)
    }
}

impl Router {
    pub fn with_orphan_ttl(orphan_ttl: Duration) -> Router {
        Router {
            parked: HashMap::new(),
            sessions: HashMap::new(),
            waits: Vec::new(),
            news: Vec::new(),
            orphans: HashMap::new(),
            orphan_ttl,
            #[cfg(test)]
            trees: 0,
        }
    }

    /// Does what the socket's threads reported.
    pub fn event(&mut self, event: Event, target: &mut dyn Target) {
        match event {
            Event::Request(req) => self.handle(req, target),
            Event::Closed(conn) => self.closed(conn),
        }
    }

    /// Runs `req` on `target`: a ready answer (or an error) goes back at once, a pending one is
    /// parked. With `MAX_PARKED` requests already waiting it is answered `busy` and not run (a
    /// command is not known to park before it has run, so at the cap every request is refused).
    pub fn handle(&mut self, req: Request, target: &mut dyn Target) {
        let Request {
            conn,
            cmd,
            params,
            reply,
            peer,
        } = req;
        if self.waiting() >= MAX_PARKED {
            reply.answer(Err(busy_requests()));
            return;
        }
        // A command that is not there is answered as the engine answers it, before any tree is
        // built: a flood of `{"cmd":"x","params":[0,0,...]}` costs the main thread a lookup each.
        if !target.knows(&cmd) {
            let message = format!("no command `{cmd}`");
            reply.answer(Err(EngineError::new(ErrorCode::NotFound, message)));
            return;
        }
        // The tree is built here, for the one request that runs now, and gone with it.
        #[cfg(test)]
        {
            self.trees = self.trees.saturating_add(1);
        }
        let mut params = match serde_json::from_str::<Value>(params.get()) {
            Ok(params) => params,
            Err(e) => {
                let message = format!("not a request: params: {e}");
                reply.answer(Err(EngineError::new(ErrorCode::BadParams, message)));
                return;
            }
        };
        let binds = (cmd == REQUEST_SESSION).then(|| {
            put_peer(&mut params, peer.as_deref());
            params
                .get("client")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .trim()
                .to_owned()
        });
        if let Some(tab) = self.waits_for_person(conn, &cmd, &params, target) {
            self.waits.push(Waits {
                conn,
                tab,
                cmd,
                params,
                reply,
                since: Instant::now(),
            });
            return;
        }
        self.run(conn, &cmd, params, binds, reply, target);
    }

    /// The tab `cmd` on `conn` waits for: the person uses it, or an earlier call of the connection
    /// waits for it already (they run in the order they came).
    fn waits_for_person(
        &self,
        conn: ConnId,
        cmd: &str,
        params: &Value,
        target: &dyn Target,
    ) -> Option<TabId> {
        if !WAITS_FOR_PERSON.contains(&cmd) || self.sessions.get(&conn).is_none_or(|s| s.spent) {
            return None;
        }
        let Touch::Tab(tab) = touch_of(cmd, params) else {
            return None;
        };
        let behind = || self.waits.iter().any(|w| w.conn == conn && w.tab == tab);
        (target.person_uses(tab) || behind()).then_some(tab)
    }

    /// The person may be done with a tab (they were quiet for a while, went to another one, or a
    /// while has passed): each call that waited for one now runs, goes on waiting, or, after
    /// `PERSON_WAIT`, is answered `PERSON_IN_TAB`.
    pub fn person_moved(&mut self, target: &mut dyn Target) {
        self.person_moved_at(Instant::now(), target);
    }

    fn person_moved_at(&mut self, now: Instant, target: &mut dyn Target) {
        for w in std::mem::take(&mut self.waits) {
            if !target.person_uses(w.tab) {
                self.run(w.conn, &w.cmd, w.params, None, w.reply, target);
            } else if now.saturating_duration_since(w.since) < PERSON_WAIT {
                self.waits.push(w);
            } else {
                w.reply
                    .answer(Err(EngineError::new(ErrorCode::Unavailable, PERSON_IN_TAB)));
            }
        }
    }

    /// Runs a request whose turn it is (`handle`).
    fn run(
        &mut self,
        conn: ConnId,
        cmd: &str,
        params: Value,
        binds: Option<String>,
        reply: Responder,
        target: &mut dyn Target,
    ) {
        let (grant, call) = self.grant_for(conn, cmd, &params);
        let out = target.execute(cmd, params, grant);
        match out {
            Ok(Outcome::Pending(id)) => {
                self.parked.insert(
                    id,
                    Parked {
                        conn,
                        reply,
                        binds,
                        call,
                    },
                );
            }
            Ok(Outcome::Ready(v)) => self.finish(conn, binds, call, reply, Ok(v), None),
            Err(e) => self.finish(conn, binds, call, reply, Err(e), None),
        }
    }

    /// The grant a call of `cmd` on `conn` runs with, and the session call it is: an **Allow once**
    /// session is spent by its first call (any but `agent.requestSession`), so no later call gets
    /// its grant, even one sent before the first is answered.
    fn grant_for(
        &mut self,
        conn: ConnId,
        cmd: &str,
        params: &Value,
    ) -> (Option<AgentGrant>, Option<SessionCall>) {
        let Some(session) = self.sessions.get_mut(&conn) else {
            return (None, None);
        };
        if session.spent {
            return (None, None);
        }
        let grant = session.grant;
        if cmd == REQUEST_SESSION {
            return (Some(grant), None);
        }
        let last = session.once;
        if last {
            session.spent = true;
        }
        let id = grant.session();
        self.news.push(AgentNews::Called {
            session: id,
            touch: Touch::Nothing,
        });
        let call = SessionCall {
            session: id,
            cmd: cmd.to_owned(),
            touch: touch_of(cmd, params),
            last,
        };
        (Some(grant), Some(call))
    }

    /// A request's answer goes: a session start binds (or not), a session call reports the tab it
    /// touched, and an **Allow once** session ends with its one call.
    fn finish(
        &mut self,
        conn: ConnId,
        binds: Option<String>,
        call: Option<SessionCall>,
        reply: Responder,
        answer: Result<Value, EngineError>,
        id: Option<ReplyId>,
    ) {
        if let Some(client) = binds {
            self.bind(conn, client, reply.conn_state(), &answer, id);
        }
        if let Some(call) = call {
            let touch = touch_of_answer(&call.cmd, call.touch, &answer);
            if touch != Touch::Nothing {
                self.news.push(AgentNews::Called {
                    session: call.session,
                    touch,
                });
            }
            if call.last {
                self.revoke(call.session, SessionEnd::OnceSpent);
            }
        }
        reply.answer(answer);
    }

    /// The answer to `conn`'s `agent.requestSession`: an approved session (`{session, mode}` with a
    /// session other than 0, a test world's, and a mode of `AgentMode`) becomes the connection's
    /// grant, in place of one it held. Anything else (a denial, a test world's `test`) binds
    /// nothing and leaves what the connection held.
    fn bind(
        &mut self,
        conn: ConnId,
        client: String,
        state: Arc<ConnState>,
        answer: &Result<Value, EngineError>,
        reply: Option<ReplyId>,
    ) {
        let Ok(value) = answer else {
            return;
        };
        let Ok(AgentSessionAnswer {
            session,
            mode,
            once,
            full,
            ..
        }) = serde_json::from_value::<AgentSessionAnswer>(value.clone())
        else {
            return;
        };
        let Ok(mode) = serde_json::from_value::<AgentMode>(Value::String(mode)) else {
            return;
        };
        if session == 0 {
            return;
        }
        // A connection holds one session: a new approval ends the one it held, everywhere.
        if let Some(old) = self.sessions.get(&conn).map(|s| s.grant.session()) {
            self.revoke(old, SessionEnd::Replaced);
        }
        self.sessions.insert(
            conn,
            Session {
                grant: AgentGrant::approved(session, mode),
                once,
                spent: false,
                conn: state,
            },
        );
        self.news.push(AgentNews::Began {
            session,
            reply,
            client,
            mode,
            once,
            full,
        });
    }

    /// Ends the agent session `session` quietly: no connection holds its grant any more, so the
    /// next request on it runs as a plain script call (refused on the real profile without a
    /// session). The engine stops what it is still doing in a page. Used when a new approval replaces a session and
    /// when an **Allow once** session's call is done; the person's **Stop** is `stop`.
    pub fn revoke(&mut self, session: u64, why: SessionEnd) {
        let before = self.sessions.len();
        self.sessions.retain(|_, s| s.grant.session() != session);
        if self.sessions.len() != before {
            self.news.push(AgentNews::Ended { session, why });
        }
    }

    /// The person stopped the agent session `session` (**Stop**), or its lifetime ended (ADR-010
    /// decision 3): its grant goes, every request of its connection still waiting is answered
    /// `AGENT_SESSION_STOPPED` (`AGENT_ACCESS_OFF` when Agent access was turned off; their commands still run out in the engine; their late answers find
    /// nothing, as for a closed connection), and the connection is closed. An unknown session does
    /// nothing.
    pub fn stop(&mut self, session: u64, why: SessionEnd) {
        let conns: Vec<ConnId> = self
            .sessions
            .iter()
            .filter(|(_, s)| s.grant.session() == session)
            .map(|(conn, _)| *conn)
            .collect();
        for conn in conns {
            let Some(held) = self.sessions.remove(&conn) else {
                continue;
            };
            let waiting: Vec<ReplyId> = self
                .parked
                .iter()
                .filter(|(_, p)| p.conn == conn)
                .map(|(id, _)| *id)
                .collect();
            let now = Instant::now();
            // The ones that wait for the person have not run: nothing of them is left to come.
            let mut last = None;
            for w in self.waits.extract_if(.., |w| w.conn == conn) {
                if let Some(before) = last.replace(w.reply) {
                    stopped(before, why, false);
                }
            }
            for id in waiting {
                if let Some(parked) = self.parked.remove(&id) {
                    // The last one closes the connection after it is written; the others go first.
                    if let Some(before) = last.replace(parked.reply) {
                        stopped(before, why, false);
                    }
                    self.orphans.insert(id, now);
                }
            }
            match last {
                Some(reply) => stopped(reply, why, true),
                None => {
                    held.conn.close();
                }
            }
            self.news.push(AgentNews::Ended { session, why });
        }
    }

    /// Stops every agent session (`stop`): the Mac sleeps or locks, the profile changes, Agent
    /// access is turned off, Emblem quits.
    pub fn stop_all(&mut self, why: SessionEnd) {
        let mut all: Vec<u64> = self.sessions.values().map(|s| s.grant.session()).collect();
        all.sort_unstable();
        all.dedup();
        for session in all {
            self.stop(session, why);
        }
    }

    /// What happened to the agent sessions since the last call, oldest first.
    pub fn take_news(&mut self) -> Vec<AgentNews> {
        std::mem::take(&mut self.news)
    }

    /// The approved agent session `conn` holds and may still use, if any.
    #[cfg(test)]
    pub fn session_of(&self, conn: ConnId) -> Option<AgentGrant> {
        self.sessions
            .get(&conn)
            .filter(|s| !s.spent)
            .map(|s| s.grant)
    }

    /// The answer for `id` landed: it goes to the request that waits for it. One whose connection
    /// has closed (or that was forgotten) is dropped without a word.
    pub fn deliver(&mut self, id: ReplyId, result: Result<Value, EngineError>) {
        if let Some(parked) = self.parked.remove(&id) {
            self.finish(
                parked.conn,
                parked.binds,
                parked.call,
                parked.reply,
                result,
                Some(id),
            );
        } else {
            self.orphans.remove(&id);
        }
    }

    /// The connection `conn` has ended: its agent session, if it held one, ends with it, and the
    /// requests it parked are dropped, with no answer (there is nobody to read it). Their commands keep running in the engine; the late answer finds
    /// nothing waiting (`deliver`), and until it comes each still counts toward the cap.
    pub fn closed(&mut self, conn: ConnId) {
        if let Some(held) = self.sessions.remove(&conn) {
            self.news.push(AgentNews::Ended {
                session: held.grant.session(),
                why: SessionEnd::Closed,
            });
        }
        for w in self.waits.extract_if(.., |w| w.conn == conn) {
            w.reply.abandon();
        }
        let gone: Vec<ReplyId> = self
            .parked
            .iter()
            .filter(|(_, p)| p.conn == conn)
            .map(|(id, _)| *id)
            .collect();
        let now = Instant::now();
        for id in gone {
            if let Some(parked) = self.parked.remove(&id) {
                if parked.binds.is_some() {
                    self.news.push(AgentNews::AskGone { reply: id });
                }
                parked.reply.abandon();
                self.orphans.insert(id, now);
            }
        }
    }

    /// How many requests count toward `MAX_PARKED`: those waiting (for an answer, or for the
    /// person) and those orphaned. Orphans past
    /// their time are forgotten first, when the count is at the cap (so the common case is O(1)).
    fn waiting(&mut self) -> usize {
        let held = self.parked.len().saturating_add(self.waits.len());
        let count = held.saturating_add(self.orphans.len());
        if count < MAX_PARKED {
            return count;
        }
        let ttl = self.orphan_ttl;
        self.orphans.retain(|_, since| since.elapsed() < ttl);
        held.saturating_add(self.orphans.len())
    }

    /// How many params trees `handle` has built: one for each request that ran, none for one that
    /// was refused first (an unknown command, the cap).
    #[cfg(test)]
    pub fn trees_built(&self) -> usize {
        self.trees
    }

    /// How many requests wait for an answer on a connection that is open.
    #[cfg(test)]
    pub fn parked(&self) -> usize {
        self.parked.len()
    }

    /// How many requests count toward the cap: the waiting ones and the orphaned ones.
    #[cfg(test)]
    pub fn outstanding(&self) -> usize {
        self.parked.len().saturating_add(self.orphans.len())
    }
}

/// Answers a request of an agent session stopped for `why`: `AGENT_ACCESS_OFF` when Agent access
/// was turned off, `AGENT_SESSION_STOPPED` otherwise; `last` closes the connection after it.
fn stopped(reply: Responder, why: SessionEnd, last: bool) {
    let message = match why {
        SessionEnd::AccessOff => AGENT_ACCESS_OFF,
        _ => AGENT_SESSION_STOPPED,
    };
    let why = Err(EngineError::new(ErrorCode::Unavailable, message));
    if last {
        reply.answer_then_close(why);
    } else {
        reply.answer(why);
    }
}

/// Puts the connection's `peer` in an `agent.requestSession`'s params: a `peer` the client sent is
/// always taken out first, so the person is never shown the client's own word for who it is.
/// Params that are not an object are left for the engine to refuse.
fn put_peer(params: &mut Value, peer: Option<&Value>) {
    let Some(fields) = params.as_object_mut() else {
        return;
    };
    fields.remove("peer");
    if let Some(peer) = peer {
        fields.insert("peer".to_owned(), peer.clone());
    }
}

// ---- the socket -------------------------------------------------------------------------------

/// How the server learns who is on the other end: the peer's user. `Transport::peer` in the app.
pub type PeerUser = fn(&Stream) -> io::Result<User>;

/// How the server tells the person who is on the other end (ADR-010 decision 3): a label
/// `{pid, path, signing}` read once per accepted connection, or `None` where the platform cannot
/// tell. `Transport::label` in the app.
pub type PeerLabel = fn(&Stream) -> Option<Value>;

/// Where the reader hands what happens on its connection: `false` once the main thread is gone.
pub type Forward = Arc<dyn Fn(Event) -> bool + Send + Sync>;

/// How many connections are open (admitted and not ended): the count the cap is checked against.
pub type Live = Arc<AtomicUsize>;

/// One open connection's place in the count. The connection's `ConnState` holds it, and that is held
/// by both of its threads and by every request of the connection that has not been answered or
/// dropped, so it is given back when the last of them is gone, whichever way: a client that closes
/// (once the main thread has dealt with what it queued), an error, an oversized line, a browser that
/// is gone, a thread that could not be started.
struct Slot(Arc<AtomicUsize>);

impl Drop for Slot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// A listening socket. `remove` takes it away (the browser does on quit).
pub struct Server {
    path: PathBuf,
    remover: Remover,
}

impl std::fmt::Debug for Server {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("Server").field(&self.path).finish()
    }
}

impl Server {
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Takes the socket's address away, so no client connects to a browser that is going away.
    pub fn remove(&self) {
        if let Err(e) = (self.remover)() {
            log(&format!("{}: {e}", self.path.display()));
        }
    }
}

/// Opens the socket of `world` if R9 allows it (`allowed`), and serves it: `Ok(None)` when it is
/// not allowed (no file is created). `profile_dir` is the world's profile folder and `tmp` gives
/// the per-user temporary folder (asked only when the profile path is too long for `sun_path`).
pub fn open(
    world: &World,
    script_socket: bool,
    profile_dir: &Path,
    tmp: &dyn Fn() -> Option<PathBuf>,
    forward: Forward,
) -> io::Result<Option<Server>> {
    if !allowed(world, script_socket) {
        return Ok(None);
    }
    let ours = Os::us()?;
    let path = Os::address(world, profile_dir, tmp, &ours)?;
    let listener = Os::bind(&path)?;
    serve_bound(path, listener, |listener| {
        serve(
            listener,
            ours,
            Peers {
                user: Os::peer,
                label: Os::label,
            },
            forward,
            Arc::new(AtomicUsize::new(0)),
        )
    })
    .map(Some)
}

/// Serves the socket bound at `path` with `start` (`serve`). If it cannot be served its file is
/// removed, so no client connects to a socket nobody accepts on.
fn serve_bound(
    path: PathBuf,
    listener: Listener,
    start: impl FnOnce(Listener) -> io::Result<Live>,
) -> io::Result<Server> {
    let remover = Os::remover(&listener, &path);
    let server = Server { path, remover };
    match start(listener) {
        Ok(_live) => Ok(server),
        Err(e) => {
            server.remove();
            Err(e)
        }
    }
}

/// What the server reads of each connection's peer: its user (the check) and its label (for the
/// approval sheet; read only for a connection that is admitted).
#[derive(Clone, Copy)]
pub struct Peers {
    pub user: PeerUser,
    pub label: PeerLabel,
}

/// Starts the accept thread on `listener`: a connection from a user other than `ours` (as
/// `peers.user` says; a failed check counts as other) is closed at once, one beyond
/// `MAX_CONNECTIONS` is answered `busy` and closed, every other gets its label (`peers.label`)
/// and its reader and writer threads. Answers how many connections are open.
pub fn serve(
    listener: Listener,
    ours: User,
    peers: Peers,
    forward: Forward,
    queued_bytes: Arc<AtomicUsize>,
) -> io::Result<Live> {
    let open_now: Live = Arc::new(AtomicUsize::new(0));
    let live = Arc::clone(&open_now);
    std::thread::Builder::new()
        .name("emblem-script-accept".to_owned())
        .spawn(move || {
            let mut next = 0_u64;
            while let Some(stream) = Os::next(&listener) {
                match stream {
                    Ok(stream) => {
                        let conn = ConnId(next);
                        next = next.wrapping_add(1);
                        admit(stream, conn, &ours, peers, &forward, &live, &queued_bytes);
                    }
                    Err(e) => {
                        log(&format!("script socket: accept: {e}"));
                        std::thread::sleep(ACCEPT_BACKOFF);
                    }
                }
            }
        })
        .map(|_| open_now)
}

/// The peer check, the cap, the peer's label, then the connection's threads.
fn admit(
    mut stream: Stream,
    conn: ConnId,
    ours: &User,
    peers: Peers,
    forward: &Forward,
    live: &Arc<AtomicUsize>,
    queued_bytes: &Arc<AtomicUsize>,
) {
    match (peers.user)(&stream) {
        Ok(user) if user == *ours => {}
        Ok(user) => {
            log(&format!(
                "script socket: refused a connection from user {user}"
            ));
            Os::end(&stream);
            return;
        }
        Err(e) => {
            log(&format!(
                "script socket: refused a connection (no peer user: {e})"
            ));
            Os::end(&stream);
            return;
        }
    }
    // Only this thread adds to the count and the others only take away, so the count cannot pass
    // the cap between this check and the increment.
    if live.load(Ordering::SeqCst) >= MAX_CONNECTIONS {
        log(&format!(
            "script socket: refused a connection ({MAX_CONNECTIONS} are open)"
        ));
        refuse_busy(&mut stream);
        return;
    }
    live.fetch_add(1, Ordering::SeqCst);
    let slot = Slot(Arc::clone(live));
    // Read once, here, from the socket itself (the audit token on the Mac): every request of the
    // connection carries it, and the router puts it in an `agent.requestSession`.
    let peer = (peers.label)(&stream).map(Arc::new);
    let writer = match Os::another(&stream) {
        Ok(w) => w,
        Err(e) => {
            log(&format!("script socket: {e}"));
            Os::end(&stream);
            return;
        }
    };
    let state = match Os::another(&stream) {
        Ok(handle) => ConnState::new(handle, Arc::clone(queued_bytes), slot),
        Err(e) => {
            log(&format!("script socket: {e}"));
            Os::end(&stream);
            return;
        }
    };
    let (to_writer, lines) = mpsc::sync_channel::<Queued>(WRITER_QUEUE);
    let writer_state = Arc::clone(&state);
    let spawned = std::thread::Builder::new()
        .name("emblem-script-write".to_owned())
        .spawn(move || write_loop(writer, &lines, &writer_state))
        .and_then(|_| {
            let forward = Arc::clone(forward);
            std::thread::Builder::new()
                .name("emblem-script-read".to_owned())
                .spawn(move || read_loop(stream, conn, peer, &to_writer, &forward, &state))
        });
    if let Err(e) = spawned {
        log(&format!("script socket: no thread for a connection: {e}"));
    }
}

/// Answers a connection beyond the cap with one `busy` line, and closes it. The reader never
/// starts: nothing it sends is read.
fn refuse_busy(stream: &mut Stream) {
    let mut line = response_line(None, &Err(busy_connections()));
    line.push('\n');
    // An error here means the peer is already gone: nothing to tell.
    let _timeout = Os::write_within(stream, BUSY_WRITE_TIMEOUT);
    let _written = stream.write_all(line.as_bytes());
    Os::end(stream);
}

/// Writes each response line until every sender is gone or the peer has closed. A write that fails
/// closes the connection (so a reader waiting for room wakes and ends). A line's bytes are given back
/// when the writer takes it off the queue, before it is written (Task 17: a line being written is no
/// longer waiting, so it must not count against an answer queued behind it); lines left in the queue
/// when this ends are dropped with it, and given back then.
fn write_loop(mut stream: Stream, lines: &mpsc::Receiver<Queued>, state: &ConnState) {
    for queued in lines {
        let Queued {
            line,
            _charge: charge,
            then_close,
        } = queued;
        drop(charge);
        let written = stream
            .write_all(line.as_bytes())
            .and_then(|()| stream.write_all(b"\n"));
        if written.is_err() || then_close {
            state.close();
            return;
        }
    }
}

/// What reading one line gave.
#[derive(Debug, PartialEq, Eq)]
enum Line {
    /// A line (its newline taken off), or the last bytes before the end of the stream.
    Text(Vec<u8>),
    /// More than `MAX_LINE` bytes before a newline.
    TooLong,
    /// The end of the stream.
    End,
}

fn read_line(reader: &mut impl io::BufRead) -> io::Result<Line> {
    let mut buf = Vec::new();
    let limit = u64::try_from(MAX_LINE + 1).unwrap_or(u64::MAX);
    let n = reader.by_ref().take(limit).read_until(b'\n', &mut buf)?;
    if n == 0 {
        return Ok(Line::End);
    }
    if buf.last() == Some(&b'\n') {
        buf.pop();
        return Ok(Line::Text(buf));
    }
    Ok(if buf.len() > MAX_LINE {
        Line::TooLong
    } else {
        Line::Text(buf)
    })
}

/// Tells the main thread that a connection's reader has ended, however it ends (a return, or a
/// panic that unwinds).
struct Closing {
    conn: ConnId,
    forward: Forward,
}

impl Drop for Closing {
    fn drop(&mut self) {
        // False once the main thread is gone: nobody to tell.
        let _gone = (self.forward)(Event::Closed(self.conn));
    }
}

/// Reads request lines until the end of the stream, an oversized line (which closes the
/// connection) or a browser that is gone.
fn read_loop(
    stream: Stream,
    conn: ConnId,
    peer: Option<Arc<Value>>,
    to_writer: &mpsc::SyncSender<Queued>,
    forward: &Forward,
    state: &Arc<ConnState>,
) {
    let _closing = Closing {
        conn,
        forward: Arc::clone(forward),
    };
    let mut reader = match Os::another(&stream) {
        Ok(s) => BufReader::new(s),
        Err(e) => {
            log(&format!("script socket: {e}"));
            Os::end(&stream);
            return;
        }
    };
    loop {
        let line = match read_line(&mut reader) {
            Ok(Line::Text(line)) => line,
            Ok(Line::End) | Err(_) => return,
            Ok(Line::TooLong) => {
                log(&format!(
                    "script socket: a request line over {MAX_LINE} bytes; closing the connection"
                ));
                // Told why first: `bad-params`, no id (it is not a request), and the writer closes
                // the connection after this line. With no writer left to say it, closed here.
                let bad = Err(EngineError::new(
                    ErrorCode::BadParams,
                    format!("a request line is over {MAX_LINE} bytes: closing the connection"),
                ));
                if to_writer
                    .send(Queued::last(response_line(None, &bad)))
                    .is_err()
                {
                    Os::end(&stream);
                }
                return;
            }
        };
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        let parsed = parse_line(&line);
        // What the reader holds while it waits for room is the request, not the line it came in.
        drop(line);
        match parsed {
            Ok(Wire { id, cmd, params }) => {
                // Room for one more request in flight, or wait for it (nothing more is read
                // meanwhile: the client's writes wait too). Closed while waiting: end.
                if !state.acquire() {
                    return;
                }
                let reply = Responder::new(id, to_writer.clone(), Arc::clone(state));
                if !forward(Event::Request(Request {
                    conn,
                    cmd,
                    params,
                    reply,
                    peer: peer.clone(),
                })) {
                    Os::end(&stream);
                    return;
                }
            }
            Err(message) => {
                let bad = Err(EngineError::new(ErrorCode::BadParams, message));
                let _gone = to_writer.send(Queued::uncharged(response_line(None, &bad)));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc as StdArc;
    use std::sync::Mutex;

    use emblem_domain::{BrowserState, SessionDoc, TabOrigin};
    use emblem_engine::{Call, Engine, Host, Registry, WebEngine, cmds};
    use emblem_primitives::TabId;
    use emblem_testkit::{FakeClock, FakeHost, FakeWeb};

    use crate::replies::{MAX_REPLIES, Replies};

    // ---- a fake browser ------------------------------------------------------------------------

    /// Answers `echo` at once with its params and `later` with a `Pending`; any other command
    /// fails with `not-found`. It records every command it was asked to run.
    #[derive(Default)]
    struct Fake {
        next: u64,
        ran: Vec<String>,
        /// The grant each command ran with, in order.
        grants: Vec<(String, Option<AgentGrant>)>,
        /// The params of each `agent.requestSession`, as the target got them.
        asks: Vec<Value>,
        /// The tab whose page the person uses.
        person: Option<TabId>,
    }

    impl Target for Fake {
        fn knows(&self, cmd: &str) -> bool {
            matches!(
                cmd,
                "echo" | "big" | "later" | "tab.new" | "tab.reload" | "agent.act" | REQUEST_SESSION
            )
        }

        fn person_uses(&self, tab: TabId) -> bool {
            self.person == Some(tab)
        }

        fn execute(
            &mut self,
            cmd: &str,
            params: Value,
            grant: Option<AgentGrant>,
        ) -> Result<Outcome<Value>, EngineError> {
            self.ran.push(cmd.to_owned());
            self.grants.push((cmd.to_owned(), grant));
            match cmd {
                // A test world's answer at once for the client `test-world`; otherwise it waits
                // for the person, like the real profile.
                REQUEST_SESSION => {
                    let test_world = params["client"] == "test-world";
                    self.asks.push(params);
                    if test_world {
                        return Ok(Outcome::Ready(json!({ "session": 0, "mode": "test" })));
                    }
                    self.next += 1;
                    Ok(Outcome::Pending(ReplyId(self.next)))
                }
                "echo" => Ok(Outcome::Ready(params)),
                "tab.new" => Ok(Outcome::Ready(json!({ "id": 9 }))),
                // An answer of the size of a page's text: `{"bytes": N}` characters.
                "big" => {
                    let n = params["bytes"]
                        .as_u64()
                        .and_then(|n| usize::try_from(n).ok());
                    Ok(Outcome::Ready(Value::String("x".repeat(n.unwrap_or(0)))))
                }
                "later" | "agent.act" => {
                    self.next += 1;
                    Ok(Outcome::Pending(ReplyId(self.next)))
                }
                "tab.reload" => Ok(Outcome::Ready(json!({}))),
                _ => Err(EngineError::new(
                    ErrorCode::NotFound,
                    format!("no command `{cmd}`"),
                )),
            }
        }
    }

    /// The target of the app's shape: a command whose answer is `Pending` has its id claimed
    /// through the host's `Replies`, as `ScriptTarget` does. `later` is pending; `early` is
    /// pending with its answer landed before `execute` returned.
    #[derive(Default)]
    struct HostTarget {
        next: u64,
        replies: Replies,
        ran: usize,
    }

    impl Target for HostTarget {
        fn knows(&self, cmd: &str) -> bool {
            matches!(cmd, "echo" | "later" | "early")
        }

        fn execute(
            &mut self,
            cmd: &str,
            params: Value,
            _grant: Option<AgentGrant>,
        ) -> Result<Outcome<Value>, EngineError> {
            self.ran += 1;
            let out = match cmd {
                "echo" => Ok(Outcome::Ready(params)),
                "later" | "early" => {
                    self.next += 1;
                    let id = ReplyId(self.next);
                    if cmd == "early" {
                        self.replies.land(id, Ok(json!("early")));
                    }
                    Ok(Outcome::Pending(id))
                }
                _ => Err(EngineError::new(ErrorCode::NotFound, "no such command")),
            };
            self.replies.claim_outcome(out)
        }
    }

    const CONN: ConnId = ConnId(1);

    /// `params` as a request holds it: the text of the value.
    fn raw(params: Value) -> Box<RawValue> {
        serde_json::value::to_raw_value(&params).unwrap()
    }

    /// `MAX_PARKED` as a request number.
    fn parked_cap() -> u64 {
        u64::try_from(MAX_PARKED).unwrap()
    }

    fn request_on(conn: ConnId, id: u64, cmd: &str) -> (Request, mpsc::Receiver<Queued>) {
        let (tx, rx) = mpsc::sync_channel(WRITER_QUEUE);
        let req = Request {
            conn,
            cmd: cmd.to_owned(),
            params: raw(json!({ "n": id })),
            reply: Responder::new(id, tx, ConnState::detached()),
            peer: None,
        };
        (req, rx)
    }

    fn request(id: u64, cmd: &str) -> (Request, mpsc::Receiver<Queued>) {
        request_on(CONN, id, cmd)
    }

    fn line(rx: &mpsc::Receiver<Queued>) -> Value {
        let queued = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        serde_json::from_str(&queued.line).unwrap()
    }

    // ---- the router -------------------------------------------------------------------------

    #[test]
    fn pending_reply_that_lands_later_is_answered_on_deliver() {
        let mut fake = Fake::default();
        let mut router = Router::default();
        let (first, rx1) = request(1, "later");
        let (second, rx2) = request(2, "later");
        router.handle(first, &mut fake);
        router.handle(second, &mut fake);
        assert_eq!(router.parked(), 2);
        assert!(rx1.try_recv().is_err());
        // The second lands first; an answer nobody waits for is dropped.
        router.deliver(ReplyId(2), Ok(json!("two")));
        router.deliver(ReplyId(77), Ok(json!("other")));
        assert_eq!(line(&rx2), json!({ "id": 2, "ok": "two" }));
        assert!(rx1.try_recv().is_err());
        router.deliver(ReplyId(1), Ok(json!("one")));
        assert_eq!(line(&rx1), json!({ "id": 1, "ok": "one" }));
        assert_eq!(router.parked(), 0);
        assert_eq!(router.outstanding(), 0);
    }

    // ---- agent sessions (ADR-010 decision 3, MCP Phase 3c-i) ----------------------------------

    /// A request on `conn` with these params, from a peer the server labelled `peer`.
    fn request_from(
        conn: ConnId,
        id: u64,
        cmd: &str,
        params: Value,
        peer: Option<Value>,
    ) -> (Request, mpsc::Receiver<Queued>) {
        let (tx, rx) = mpsc::sync_channel(WRITER_QUEUE);
        let req = Request {
            conn,
            cmd: cmd.to_owned(),
            params: raw(params),
            reply: Responder::new(id, tx, ConnState::detached()),
            peer: peer.map(Arc::new),
        };
        (req, rx)
    }

    fn ask(client: &str) -> Value {
        json!({ "client": client, "version": "1", "mode": "act" })
    }

    /// The grant the last command on the fake ran with.
    fn last_grant(fake: &Fake) -> Option<AgentGrant> {
        fake.grants.last().and_then(|(_, grant)| *grant)
    }

    /// A request on `conn` whose connection is `state` (requests of one connection share it).
    fn request_with(
        conn: ConnId,
        state: &Arc<ConnState>,
        id: u64,
        cmd: &str,
        params: Value,
    ) -> (Request, mpsc::Receiver<Queued>) {
        let (tx, rx) = mpsc::sync_channel(WRITER_QUEUE);
        let req = Request {
            conn,
            cmd: cmd.to_owned(),
            params: raw(params),
            reply: Responder::new(id, tx, Arc::clone(state)),
            peer: None,
        };
        (req, rx)
    }

    /// `conn` (over `state`) asks and the person approves `answer`; the news so far is dropped.
    fn approve(
        router: &mut Router,
        fake: &mut Fake,
        conn: ConnId,
        state: &Arc<ConnState>,
        answer: Value,
    ) {
        let (req, _rx) = request_with(conn, state, 1_000, REQUEST_SESSION, ask("try-agent"));
        router.handle(req, fake);
        let reply = ReplyId(fake.next);
        router.deliver(reply, Ok(answer));
        router.take_news();
    }

    /// 3c-ii: **Allow once**. The first call after the approval runs with the grant and spends it:
    /// a call sent before that one is answered runs without it, and the session ends when the first
    /// call's answer goes (not before: it still counts as live while it runs).
    #[test]
    fn allow_once_ends_after_one_completed_call() {
        let mut fake = Fake::default();
        let mut router = Router::default();
        let state = ConnState::detached();
        let (req, _rx) = request_with(CONN, &state, 1, REQUEST_SESSION, ask("try-agent"));
        router.handle(req, &mut fake);
        router.deliver(
            ReplyId(1),
            Ok(json!({ "session": 4, "mode": "act", "once": true })),
        );
        assert_eq!(
            router.take_news(),
            [AgentNews::Began {
                session: 4,
                reply: Some(ReplyId(1)),
                client: "try-agent".to_owned(),
                mode: AgentMode::Act,
                once: true,
                full: false,
            }]
        );
        let granted = Some(AgentGrant::approved(4, AgentMode::Act));
        assert_eq!(router.session_of(CONN), granted);
        // The one call: parked, with the grant.
        let (req, rx) = request_with(CONN, &state, 2, "later", json!({ "id": 3 }));
        router.handle(req, &mut fake);
        assert_eq!(last_grant(&fake), granted);
        assert_eq!(router.session_of(CONN), None, "spent by its first call");
        // A second call before the first is answered gets nothing.
        let (req, _rx2) = request_with(CONN, &state, 3, "echo", json!({}));
        router.handle(req, &mut fake);
        assert_eq!(last_grant(&fake), None);
        assert_eq!(
            router.take_news(),
            [AgentNews::Called {
                session: 4,
                touch: Touch::Nothing,
            }],
            "still live while its one call runs"
        );
        // The one call completes: it touched tab 3, and the session ends.
        router.deliver(ReplyId(fake.next), Ok(json!("done")));
        assert_eq!(line(&rx)["ok"], "done");
        assert_eq!(
            router.take_news(),
            [
                AgentNews::Called {
                    session: 4,
                    touch: Touch::Tab(TabId(3)),
                },
                AgentNews::Ended {
                    session: 4,
                    why: SessionEnd::OnceSpent
                },
            ]
        );
        let (req, _rx) = request_with(CONN, &state, 4, "echo", json!({}));
        router.handle(req, &mut fake);
        assert_eq!(last_grant(&fake), None);
        assert!(!state.is_closed(), "Allow once leaves the connection open");
        // A session for the whole time is not spent by a call.
        approve(
            &mut router,
            &mut fake,
            CONN,
            &state,
            json!({ "session": 5, "mode": "act" }),
        );
        for id in 5..8 {
            let (req, _rx) = request_with(CONN, &state, id, "echo", json!({}));
            router.handle(req, &mut fake);
            assert_eq!(
                last_grant(&fake),
                Some(AgentGrant::approved(5, AgentMode::Act))
            );
        }
    }

    /// A session's click in the tab the person uses waits until they are done, and so does what the
    /// session sent after it for that tab. Reading there, and working in another tab, goes on; so
    /// does a plain script call.
    #[test]
    fn a_sessions_click_waits_while_the_person_uses_the_tab() {
        let mut fake = Fake {
            person: Some(TabId(3)),
            ..Fake::default()
        };
        let mut router = Router::default();
        let state = ConnState::detached();
        let session = json!({ "session": 7, "mode": "act" });
        approve(&mut router, &mut fake, CONN, &state, session);
        fake.ran.clear();
        let send = |router: &mut Router, fake: &mut Fake, id, cmd, tab: u64| {
            let (req, rx) = request_with(CONN, &state, id, cmd, json!({ "id": tab }));
            router.handle(req, fake);
            rx
        };
        let click = send(&mut router, &mut fake, 1, "agent.act", 3);
        let reload = send(&mut router, &mut fake, 2, "tab.reload", 3);
        assert!(fake.ran.is_empty(), "{:?}", fake.ran);
        let _read = send(&mut router, &mut fake, 3, "echo", 3);
        let _other = send(&mut router, &mut fake, 4, "agent.act", 4);
        let (plain, _rx) = request_on(ConnId(9), 5, "agent.act");
        router.handle(plain, &mut fake);
        assert_eq!(fake.ran, ["echo", "agent.act", "agent.act"]);
        assert_eq!(router.waiting(), 4, "the two that wait count");

        // Still there: they go on waiting.
        router.person_moved(&mut fake);
        assert_eq!(fake.ran.len(), 3);
        // Done: both run, in order, under the session's grant.
        fake.person = None;
        router.person_moved(&mut fake);
        assert_eq!(fake.ran[3..], ["agent.act", "tab.reload"]);
        assert_eq!(
            last_grant(&fake),
            Some(AgentGrant::approved(7, AgentMode::Act))
        );
        assert_eq!(line(&reload)["ok"], json!({}));
        router.deliver(ReplyId(fake.next), Ok(json!("clicked")));
        assert_eq!(line(&click)["ok"], "clicked");
    }

    /// The person stays: the agent is told after `PERSON_WAIT`, and nothing was done. **Stop** and a
    /// closed connection take a call that waits with them.
    #[test]
    fn a_click_that_waited_too_long_is_answered_and_never_runs() {
        let mut fake = Fake {
            person: Some(TabId(3)),
            ..Fake::default()
        };
        let mut router = Router::default();
        let state = ConnState::detached();
        let session = json!({ "session": 7, "mode": "act" });
        approve(&mut router, &mut fake, CONN, &state, session);
        fake.ran.clear();
        let send = |router: &mut Router, fake: &mut Fake, id| {
            let (req, rx) = request_with(CONN, &state, id, "agent.act", json!({ "id": 3 }));
            router.handle(req, fake);
            rx
        };
        let late = send(&mut router, &mut fake, 1);
        let now = Instant::now();
        router.person_moved_at(now + PERSON_WAIT / 2, &mut fake);
        assert!(late.try_recv().is_err());
        router.person_moved_at(now + PERSON_WAIT, &mut fake);
        let answer = line(&late);
        assert_eq!(answer["err"]["code"], "unavailable");
        assert_eq!(answer["err"]["message"], PERSON_IN_TAB);

        let ended = send(&mut router, &mut fake, 2);
        router.stop(7, SessionEnd::Stop);
        let queued = ended.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(queued.line.contains(AGENT_SESSION_STOPPED));
        assert!(closes_after(&queued));

        let session = json!({ "session": 8, "mode": "act" });
        approve(&mut router, &mut fake, CONN, &state, session);
        let gone = send(&mut router, &mut fake, 3);
        router.closed(CONN);
        assert!(gone.try_recv().is_err());
        assert_eq!(router.waiting(), 0);
        fake.person = None;
        router.person_moved(&mut fake);
        assert!(!fake.ran.iter().any(|c| c == "agent.act"), "{:?}", fake.ran);
    }

    /// Whether the writer closes the connection after this line.
    fn closes_after(queued: &Queued) -> bool {
        queued.then_close
    }

    /// 3c-ii: **Stop**. The session's grant goes at once, every request its connection still waits
    /// on is answered "the person stopped this agent session" (the last one closes the connection
    /// once it is written), and with nothing waiting the connection is closed at once. Another
    /// session is untouched; an unknown one changes nothing.
    #[test]
    fn stop_revokes_answers_in_flight_requests_and_closes_the_connection() {
        let mut fake = Fake::default();
        let mut router = Router::default();
        let (a, b) = (ConnId(1), ConnId(2));
        let (sa, sb) = (ConnState::detached(), ConnState::detached());
        approve(
            &mut router,
            &mut fake,
            a,
            &sa,
            json!({ "session": 7, "mode": "act" }),
        );
        approve(
            &mut router,
            &mut fake,
            b,
            &sb,
            json!({ "session": 8, "mode": "observe" }),
        );
        let (req, rx1) = request_with(a, &sa, 1, "later", json!({ "id": 1 }));
        router.handle(req, &mut fake);
        let first = ReplyId(fake.next);
        let (req, rx2) = request_with(a, &sa, 2, "later", json!({}));
        router.handle(req, &mut fake);
        let (req, rx_b) = request_with(b, &sb, 3, "later", json!({}));
        router.handle(req, &mut fake);
        router.take_news();
        router.stop(99, SessionEnd::Stop);
        assert!(router.take_news().is_empty());
        router.stop(7, SessionEnd::Stop);
        let mut lines = Vec::new();
        for rx in [&rx1, &rx2] {
            let queued = rx.recv_timeout(Duration::from_secs(5)).unwrap();
            let got: Value = serde_json::from_str(&queued.line).unwrap();
            assert_eq!(got["err"]["message"], AGENT_SESSION_STOPPED);
            assert_eq!(got["err"]["code"], "unavailable");
            lines.push(closes_after(&queued));
        }
        assert_eq!(
            lines.iter().filter(|c| **c).count(),
            1,
            "one line closes it"
        );
        assert_eq!(router.session_of(a), None);
        assert_eq!(
            router.take_news(),
            [AgentNews::Ended {
                session: 7,
                why: SessionEnd::Stop
            }]
        );
        // The engine's late answer finds nothing.
        router.deliver(first, Ok(json!("late")));
        assert!(rx1.try_recv().is_err());
        // Another session is untouched.
        assert!(rx_b.try_recv().is_err());
        assert!(router.session_of(b).is_some());
        assert!(!sb.is_closed());
        // Its one waiting request is the last line, which closes the connection.
        router.stop(8, SessionEnd::Idle);
        let queued = rx_b.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(closes_after(&queued));
        assert!(queued.line.contains(AGENT_SESSION_STOPPED));
        assert_eq!(router.session_of(b), None);
        assert_eq!(
            router.take_news(),
            [AgentNews::Ended {
                session: 8,
                why: SessionEnd::Idle
            }]
        );
        // Stop all: every live session; with nothing waiting, each connection is closed at once.
        let (c, d) = (ConnId(3), ConnId(4));
        let (sc, sd) = (ConnState::detached(), ConnState::detached());
        approve(
            &mut router,
            &mut fake,
            c,
            &sc,
            json!({ "session": 10, "mode": "act" }),
        );
        approve(
            &mut router,
            &mut fake,
            d,
            &sd,
            json!({ "session": 11, "mode": "dev" }),
        );
        router.stop_all(SessionEnd::Away);
        assert!(sc.is_closed() && sd.is_closed());
        assert_eq!(
            router.take_news(),
            [
                AgentNews::Ended {
                    session: 10,
                    why: SessionEnd::Away
                },
                AgentNews::Ended {
                    session: 11,
                    why: SessionEnd::Away
                }
            ]
        );
    }

    /// Agent access turned off stops every session as Stop does, but its waiting requests are
    /// answered with the cause (`AGENT_ACCESS_OFF`), and the news says why (`AccessOff`).
    #[test]
    fn agent_access_off_stops_every_session_with_its_own_answer() {
        let mut fake = Fake::default();
        let mut router = Router::default();
        let (a, b) = (ConnId(1), ConnId(2));
        let (sa, sb) = (ConnState::detached(), ConnState::detached());
        approve(
            &mut router,
            &mut fake,
            a,
            &sa,
            json!({ "session": 7, "mode": "act" }),
        );
        approve(
            &mut router,
            &mut fake,
            b,
            &sb,
            json!({ "session": 8, "mode": "observe" }),
        );
        let (req, rx) = request_with(a, &sa, 1, "later", json!({ "id": 1 }));
        router.handle(req, &mut fake);
        router.take_news();
        router.stop_all(SessionEnd::AccessOff);
        let queued = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let got: Value = serde_json::from_str(&queued.line).unwrap();
        assert_eq!(got["err"]["message"], AGENT_ACCESS_OFF);
        assert_eq!(got["err"]["code"], "unavailable");
        assert!(closes_after(&queued));
        assert!(sb.is_closed(), "nothing waited: closed at once");
        assert_eq!((router.session_of(a), router.session_of(b)), (None, None));
        assert_eq!(router.parked(), 0);
        assert_eq!(
            router.take_news(),
            [
                AgentNews::Ended {
                    session: 7,
                    why: SessionEnd::AccessOff
                },
                AgentNews::Ended {
                    session: 8,
                    why: SessionEnd::AccessOff
                }
            ]
        );
    }

    /// 3c-ii: what a session's calls touched, for the banners: the tab a call names, the selected
    /// one for a tab command that names none, the tab `tab.new` opened, and nothing for the session
    /// start, the probe, or a call that failed. A plain script call reports nothing.
    #[test]
    fn a_sessions_calls_report_the_tabs_they_touched() {
        assert_eq!(
            touch_of("agent.snapshot", &json!({ "id": 4 })),
            Touch::Tab(TabId(4))
        );
        assert_eq!(touch_of("tab.reload", &json!({})), Touch::Selected);
        assert_eq!(touch_of("window.probe", &json!({})), Touch::Nothing);
        assert_eq!(
            touch_of(REQUEST_SESSION, &json!({ "id": 1 })),
            Touch::Nothing
        );
        let failed = Err(EngineError::new(ErrorCode::Unavailable, "no"));
        assert_eq!(
            touch_of_answer("page.text", Touch::Selected, &failed),
            Touch::Nothing
        );
        assert_eq!(
            touch_of_answer("tab.new", Touch::Nothing, &Ok(json!({ "id": 12 }))),
            Touch::Tab(TabId(12))
        );
        let mut fake = Fake::default();
        let mut router = Router::default();
        let state = ConnState::detached();
        let (req, _rx) = request_with(CONN, &state, 1, "echo", json!({ "id": 2 }));
        router.handle(req, &mut fake);
        assert!(router.take_news().is_empty(), "no session, no news");
        approve(
            &mut router,
            &mut fake,
            CONN,
            &state,
            json!({ "session": 3, "mode": "act" }),
        );
        let calls = [
            ("echo", json!({ "id": 2 }), Some(Touch::Tab(TabId(2)))),
            ("echo", json!({}), Some(Touch::Selected)),
            ("tab.new", json!({}), Some(Touch::Tab(TabId(9)))),
            ("nope", json!({ "id": 5 }), None),
        ];
        for (n, (cmd, params, touch)) in calls.into_iter().enumerate() {
            let (req, _rx) = request_with(CONN, &state, u64::try_from(n).unwrap(), cmd, params);
            router.handle(req, &mut fake);
            let news = router.take_news();
            let touched: Vec<Touch> = news
                .iter()
                .filter_map(|n| match n {
                    AgentNews::Called { touch, .. } if *touch != Touch::Nothing => Some(*touch),
                    _ => None,
                })
                .collect();
            if cmd == "nope" {
                // Not a command: refused before it runs, so not a call of the session.
                assert!(news.is_empty(), "{news:?}");
            } else {
                assert_eq!(touched, touch.into_iter().collect::<Vec<_>>(), "{cmd}");
            }
        }
    }

    /// 3c-ii: a connection that ends tells the app its session ended, and an ask still waiting for
    /// the person is gone (the sheet need not ask any more).
    #[test]
    fn a_closed_connection_ends_its_session_and_its_ask() {
        let mut fake = Fake::default();
        let mut router = Router::default();
        let state = ConnState::detached();
        approve(
            &mut router,
            &mut fake,
            CONN,
            &state,
            json!({ "session": 6, "mode": "act" }),
        );
        let (req, _rx) = request_with(CONN, &state, 2, REQUEST_SESSION, ask("again"));
        router.handle(req, &mut fake);
        let asked = ReplyId(fake.next);
        router.take_news();
        router.closed(CONN);
        assert_eq!(
            router.take_news(),
            [
                AgentNews::Ended {
                    session: 6,
                    why: SessionEnd::Closed
                },
                AgentNews::AskGone { reply: asked },
            ]
        );
    }

    #[test]
    fn the_router_replaces_a_peer_the_client_sent_with_its_own() {
        let mut fake = Fake::default();
        let mut router = Router::default();
        let ours = json!({ "pid": 42, "path": "/bin/agent", "signing": "unsigned" });
        let mut lying = ask("agent");
        lying["peer"] = json!({ "pid": 1, "signing": "signed com.apple.Safari team APPLE" });
        let (req, _rx) = request_from(CONN, 1, REQUEST_SESSION, lying.clone(), Some(ours.clone()));
        router.handle(req, &mut fake);
        assert_eq!(fake.asks[0]["peer"], ours);
        assert_eq!(fake.asks[0]["client"], "agent");
        // A platform that cannot tell: the client's word is taken out all the same.
        let (req, _rx) = request_from(CONN, 2, REQUEST_SESSION, lying.clone(), None);
        router.handle(req, &mut fake);
        assert!(fake.asks[1].get("peer").is_none(), "{}", fake.asks[1]);
        // Another command's params are left as they came.
        let (req, rx) = request_from(CONN, 3, "echo", lying.clone(), Some(ours));
        router.handle(req, &mut fake);
        assert_eq!(line(&rx)["ok"], lying);
    }

    #[test]
    fn an_approved_session_binds_to_its_connection_only() {
        let mut fake = Fake::default();
        let mut router = Router::default();
        let (a, b) = (ConnId(1), ConnId(2));
        let (req, rx) = request_from(a, 1, REQUEST_SESSION, ask("agent"), None);
        router.handle(req, &mut fake);
        assert_eq!(router.parked(), 1);
        assert_eq!(last_grant(&fake), None, "asked without a grant");
        // The person approved: the answer reaches the client and the grant the connection.
        router.deliver(ReplyId(1), Ok(json!({ "session": 5, "mode": "observe" })));
        assert_eq!(
            line(&rx),
            json!({ "id": 1, "ok": { "session": 5, "mode": "observe" } })
        );
        let granted = Some(AgentGrant::approved(5, AgentMode::Observe));
        assert_eq!(router.session_of(a), granted);
        // Every later call on that connection carries it; another connection's does not.
        let (req, _rx) = request_from(a, 2, "echo", json!({}), None);
        router.handle(req, &mut fake);
        assert_eq!(last_grant(&fake), granted);
        let (req, _rx) = request_from(b, 3, "echo", json!({}), None);
        router.handle(req, &mut fake);
        assert_eq!(last_grant(&fake), None);
        assert_eq!(router.session_of(b), None);
        let (req, _rx) = request_from(a, 4, "later", json!({}), None);
        router.handle(req, &mut fake);
        assert_eq!(last_grant(&fake), granted);
        // The connection ends: so does its session.
        router.closed(a);
        assert_eq!(router.session_of(a), None);
    }

    #[test]
    fn revoke_ends_a_session_on_every_connection_that_holds_it() {
        let mut fake = Fake::default();
        let mut router = Router::default();
        let (a, b) = (ConnId(1), ConnId(2));
        for (conn, id, session) in [(a, 1_u64, 7_u64), (b, 2, 8)] {
            let (req, _rx) = request_from(conn, id, REQUEST_SESSION, ask("agent"), None);
            router.handle(req, &mut fake);
            router.deliver(
                ReplyId(id),
                Ok(json!({ "session": session, "mode": "act" })),
            );
        }
        router.revoke(7, SessionEnd::Stop);
        assert_eq!(router.session_of(a), None);
        assert_eq!(
            router.session_of(b),
            Some(AgentGrant::approved(8, AgentMode::Act))
        );
        let (req, _rx) = request_from(a, 3, "echo", json!({}), None);
        router.handle(req, &mut fake);
        assert_eq!(last_grant(&fake), None, "a stopped session carries nothing");
        // An unknown session: nothing changes.
        router.revoke(99, SessionEnd::Stop);
        assert!(router.session_of(b).is_some());
        // A new approval on a connection ends the session it held.
        let (req, _rx) = request_from(b, 4, REQUEST_SESSION, ask("agent"), None);
        router.handle(req, &mut fake);
        assert_eq!(
            last_grant(&fake),
            Some(AgentGrant::approved(8, AgentMode::Act))
        );
        router.deliver(ReplyId(3), Ok(json!({ "session": 9, "mode": "dev" })));
        assert_eq!(
            router.session_of(b),
            Some(AgentGrant::approved(9, AgentMode::Dev))
        );
    }

    #[test]
    fn a_denied_or_test_world_answer_binds_nothing() {
        let mut fake = Fake::default();
        let mut router = Router::default();
        let (req, rx) = request_from(CONN, 1, REQUEST_SESSION, ask("agent"), None);
        router.handle(req, &mut fake);
        let denied = EngineError::new(ErrorCode::Unavailable, cmds::AGENT_SESSION_DENIED);
        router.deliver(ReplyId(1), Err(denied));
        assert_eq!(line(&rx)["err"]["message"], cmds::AGENT_SESSION_DENIED);
        assert_eq!(router.session_of(CONN), None);
        // A test world's session (0, `test`) is no grant: the engine needs none there.
        let (req, rx) = request_from(CONN, 2, REQUEST_SESSION, ask("test-world"), None);
        router.handle(req, &mut fake);
        assert_eq!(line(&rx)["ok"]["mode"], "test");
        assert_eq!(router.session_of(CONN), None);
        // Only an answer to that connection's own `agent.requestSession` binds: the same words
        // as the answer of another command do not.
        let (req, _rx) = request_from(CONN, 3, "later", json!({}), None);
        router.handle(req, &mut fake);
        router.deliver(ReplyId(2), Ok(json!({ "session": 5, "mode": "dev" })));
        assert_eq!(router.session_of(CONN), None);
        // Nor an answer with a mode that is not one.
        let (req, _rx) = request_from(CONN, 4, REQUEST_SESSION, ask("agent"), None);
        router.handle(req, &mut fake);
        router.deliver(ReplyId(3), Ok(json!({ "session": 5, "mode": "root" })));
        assert_eq!(router.session_of(CONN), None);
    }

    #[test]
    fn pending_reply_that_arrives_before_execute_returns_is_answered() {
        // The answer lands inside `execute` (a page that answers at once): the host turns the
        // `Pending` into the answer, and the router answers it with nothing left parked.
        let mut target = HostTarget::default();
        let mut router = Router::default();
        let (req, rx) = request(4, "early");
        router.handle(req, &mut target);
        assert_eq!(line(&rx), json!({ "id": 4, "ok": "early" }));
        assert_eq!(router.parked(), 0);
        assert_eq!(target.replies.claimed(), 0);
        assert_eq!(target.replies.unclaimed(), 0);
    }

    #[test]
    fn reply_never_evicted() {
        // A request parks; its answer lands; more than the ring holds of other answers land
        // before the router looks. The ring would have pushed the parked answer out.
        let mut target = HostTarget::default();
        let (sink, mut inbox) = futures::channel::mpsc::unbounded();
        target.replies.set_sink(sink);
        let mut router = Router::default();
        let (req, rx) = request(9, "later");
        router.handle(req, &mut target);
        assert_eq!(router.parked(), 1);
        target.replies.land(ReplyId(1), Ok(json!("mine")));
        for i in 0..u64::try_from(MAX_REPLIES).unwrap() * 2 {
            target.replies.land(ReplyId(1_000 + i), Ok(Value::Null));
        }
        // Others stay bounded; the parked one reached the router's inbox.
        assert_eq!(target.replies.unclaimed(), MAX_REPLIES);
        let (id, answer) = inbox.try_recv().unwrap();
        assert_eq!(id, ReplyId(1));
        router.deliver(id, answer);
        assert_eq!(line(&rx), json!({ "id": 9, "ok": "mine" }));
        assert_eq!(router.parked(), 0);
        assert!(inbox.try_recv().is_err());
    }

    #[test]
    fn ready_and_failed_requests_are_answered_at_once() {
        let mut fake = Fake::default();
        let mut router = Router::default();
        let (ok, rx) = request(9, "echo");
        router.handle(ok, &mut fake);
        assert_eq!(line(&rx), json!({ "id": 9, "ok": { "n": 9 } }));
        let (bad, rx) = request(10, "nope");
        router.handle(bad, &mut fake);
        assert_eq!(
            line(&rx),
            json!({ "id": 10, "err": { "code": "not-found", "message": "no command `nope`" } })
        );
    }

    #[test]
    fn a_parked_request_dropped_with_the_router_is_answered_internal() {
        let mut fake = Fake::default();
        let mut router = Router::default();
        let (req, rx) = request(3, "later");
        router.handle(req, &mut fake);
        drop(router);
        let got = line(&rx);
        assert_eq!(got["id"], 3);
        assert_eq!(got["err"]["code"], "internal");
    }

    /// The 256th waiting request is accepted, the 257th is answered `busy` and its command is not
    /// run; requests that are answered at once never count.
    #[test]
    fn parked_cap_busy() {
        let mut fake = Fake::default();
        let mut router = Router::default();
        // Answered requests never fill the cap.
        for i in 0..(parked_cap() + 50) {
            let (req, rx) = request(i, "echo");
            router.handle(req, &mut fake);
            assert_eq!(line(&rx)["ok"], json!({ "n": i }));
        }
        assert_eq!(router.parked(), 0);
        assert_eq!(router.outstanding(), 0);
        let mut rxs = Vec::new();
        for i in 0..parked_cap() {
            let (req, rx) = request(i, "later");
            router.handle(req, &mut fake);
            rxs.push(rx);
        }
        // The 256th is parked, not refused.
        assert_eq!(router.parked(), MAX_PARKED);
        assert!(rxs.iter().all(|rx| rx.try_recv().is_err()));
        let ran = fake.ran.len();
        // The 257th, of any command (an echo too), is `busy` at once and is not run.
        for cmd in ["later", "echo"] {
            let (req, rx) = request(1_000, cmd);
            router.handle(req, &mut fake);
            assert_eq!(
                line(&rx),
                json!({ "id": 1_000, "err": {
                    "code": "busy",
                    "message": "too many requests are waiting for an answer (256): try again later",
                } })
            );
        }
        assert_eq!(fake.ran.len(), ran, "a refused request was run");
        assert_eq!(router.parked(), MAX_PARKED);
        // One answer frees one place.
        router.deliver(ReplyId(1), Ok(json!("one")));
        assert_eq!(router.parked(), MAX_PARKED - 1);
        let (req, rx) = request(2_000, "echo");
        router.handle(req, &mut fake);
        assert_eq!(line(&rx)["ok"], json!({ "n": 2_000 }));
    }

    /// A connection that closes drops what it parked; the late answers find nothing and answer
    /// nobody else; the commands still running count toward the cap until their answers land.
    #[test]
    fn closed_connection_drops_parked() {
        let mut fake = Fake::default();
        let mut router = Router::default();
        let gone = ConnId(7);
        let stays = ConnId(8);
        let mut gone_rx = Vec::new();
        for i in 1..=3 {
            let (req, rx) = request_on(gone, i, "later");
            router.handle(req, &mut fake);
            gone_rx.push(rx);
        }
        let (req, stays_rx) = request_on(stays, 40, "later");
        router.handle(req, &mut fake);
        assert_eq!(router.parked(), 4);
        router.closed(gone);
        assert_eq!(router.parked(), 1);
        // No `internal` line is sent to a connection that has gone either.
        assert!(gone_rx.iter().all(|rx| rx.try_recv().is_err()));
        // Their commands run on: they still count.
        assert_eq!(router.outstanding(), 4);
        // The late answers (ids 1..=3) answer nobody, and do not touch the other connection.
        for id in 1..=3 {
            router.deliver(ReplyId(id), Ok(json!("late")));
        }
        assert_eq!(router.outstanding(), 1);
        assert!(stays_rx.try_recv().is_err());
        assert!(gone_rx.iter().all(|rx| rx.try_recv().is_err()));
        // Closing it again, or a connection that parked nothing, is nothing.
        router.closed(gone);
        router.closed(ConnId(99));
        assert_eq!(router.parked(), 1);
        router.deliver(ReplyId(4), Ok(json!("mine")));
        assert_eq!(line(&stays_rx), json!({ "id": 40, "ok": "mine" }));
        assert_eq!(router.outstanding(), 0);
    }

    /// Reconnecting does not get past the cap: orphaned requests count until they end or their
    /// time is up.
    #[test]
    fn orphans_count_toward_the_cap_until_they_end() {
        for (ttl, still_busy) in [(Duration::from_secs(3_600), true), (Duration::ZERO, false)] {
            let mut fake = Fake::default();
            let mut router = Router::with_orphan_ttl(ttl);
            let first = ConnId(1);
            for i in 0..parked_cap() {
                let (req, _rx) = request_on(first, i, "later");
                router.handle(req, &mut fake);
            }
            router.closed(first);
            assert_eq!(router.parked(), 0);
            assert_eq!(router.outstanding(), MAX_PARKED);
            let ran = fake.ran.len();
            let (req, rx) = request_on(ConnId(2), 500, "echo");
            router.handle(req, &mut fake);
            let got = line(&rx);
            if still_busy {
                assert_eq!(got["err"]["code"], "busy");
                assert_eq!(fake.ran.len(), ran);
                // An answer landing frees one.
                router.deliver(ReplyId(1), Ok(Value::Null));
                let (req, rx) = request_on(ConnId(2), 501, "echo");
                router.handle(req, &mut fake);
                assert_eq!(line(&rx)["ok"], json!({ "n": 501 }));
            } else {
                // Past their time the orphans are forgotten (an answer that never comes cannot
                // lock the socket for ever).
                assert_eq!(got["ok"], json!({ "n": 500 }));
                assert_eq!(router.outstanding(), 0);
            }
        }
    }

    #[test]
    fn the_router_stays_bounded() {
        // Many connections that park and close, and answers that land after: the router ends
        // empty and never holds more than the cap.
        let mut fake = Fake::default();
        let mut router = Router::default();
        let mut ids = Vec::new();
        for round in 0..40_u64 {
            let conn = ConnId(round);
            for i in 0..20_u64 {
                let (req, _rx) = request_on(conn, i, "later");
                router.handle(req, &mut fake);
                ids.push(fake.next);
                assert!(router.outstanding() <= MAX_PARKED);
            }
            router.closed(conn);
            assert!(router.outstanding() <= MAX_PARKED);
        }
        assert_eq!(router.parked(), 0);
        for id in ids {
            router.deliver(ReplyId(id), Ok(Value::Null));
        }
        assert_eq!(router.outstanding(), 0);
    }

    // ---- the protocol -----------------------------------------------------------------------

    #[test]
    fn requests_parse_and_responses_carry_the_wire_codes() {
        let wire =
            parse_line(br#"{"id":1,"cmd":"window.probe","params":{},"extra":true}"#).unwrap();
        assert_eq!(
            (wire.id, wire.cmd.as_str(), wire.params.get()),
            (1, "window.probe", "{}")
        );
        for bad in [
            &b"not json"[..],
            br#"{"cmd":"window.probe","params":{}}"#,
            br#"{"id":1,"params":{}}"#,
            br#"{"id":1,"cmd":"window.probe"}"#,
            br#"{"id":-1,"cmd":"window.probe","params":{}}"#,
            br#"[1,"window.probe",{}]"#,
        ] {
            assert!(parse_line(bad).is_err(), "{}", String::from_utf8_lossy(bad));
        }
        assert_eq!(
            response_line(Some(5), &Ok(json!([1, 2]))),
            r#"{"id":5,"ok":[1,2]}"#
        );
        let e = EngineError::new(ErrorCode::SurfaceDenied, "no");
        let v: Value = serde_json::from_str(&response_line(None, &Err(e))).unwrap();
        assert_eq!(
            v,
            json!({ "id": null, "err": { "code": "surface-denied", "message": "no" } })
        );
    }

    #[test]
    fn real_world_refused_when_off() {
        assert!(!allowed(&World::Real, false));
        assert!(allowed(&World::Real, true));
        let t1 = World::parse("t1").unwrap();
        assert!(allowed(&t1, false));
        assert!(allowed(&t1, true));
    }

    // ---- the socket, end to end -------------------------------------------------------------
    mod socket_tests {
        use super::*;

        /// Where a test listens: nobody else's address. On the Mac a stale file is there already,
        /// which `bind` replaces.
        #[cfg(unix)]
        fn fresh_address(dir: &Path) -> PathBuf {
            let path = dir.join("script.sock");
            std::fs::write(&path, b"stale").unwrap();
            path
        }

        #[cfg(windows)]
        fn fresh_address(_: &Path) -> PathBuf {
            emblem_sys_win::pipe::unique_path("script")
        }

        fn connect(path: &Path) -> io::Result<Stream> {
            Stream::connect(path)
        }

        /// What the "main thread" of the test hears.
        enum Heard {
            Event(Event),
            Deliver(ReplyId, Result<Value, EngineError>),
        }

        /// A served socket in a fresh folder, whose events a "main thread" of the test runs on a
        /// `Fake` through a `Router`.
        struct Served {
            _dir: tempfile::TempDir,
            path: PathBuf,
            live: Live,
            /// The bytes of answers queued for writers, all connections (what `serve` was given).
            queued: StdArc<AtomicUsize>,
            /// The most of it the main thread saw right after running an event.
            peak: StdArc<AtomicUsize>,
            forwarded: StdArc<AtomicUsize>,
            /// The bytes of the requests forwarded so far: each one's command and params text.
            request_bytes: StdArc<AtomicUsize>,
            /// `(parked, outstanding)` after the latest event.
            counts: StdArc<(AtomicUsize, AtomicUsize)>,
            inbox: mpsc::Sender<Heard>,
            /// While set, `forward` says the main thread is gone.
            gone: StdArc<AtomicBool>,
            /// While set, the main thread of the harness runs nothing: events wait in its queue.
            hold: StdArc<AtomicBool>,
            /// How many connections' readers have ended (`Event::Closed`, counted on the reader's own
            /// thread, as soon as the connection is closed, whatever the main thread has left to do).
            closed: StdArc<AtomicUsize>,
            /// While set, the harness's main thread drops what it is handed instead of running it (a
            /// dropped request is answered `internal` and gives its connection's place back), so a test
            /// that has seen what it came for does not leave a slow drain running behind it.
            discard: StdArc<AtomicBool>,
        }

        impl Served {
            /// Waits until `what` holds (the threads end a moment after a client closes).
            fn until(&self, what: &str, holds: impl FnMut(&Served) -> bool) {
                self.until_within(10, what, holds);
            }

            /// `until`, for up to `secs` seconds: a connection's slot is given back when the main
            /// thread has dealt with everything the connection queued, which takes a while for
            /// requests whose answers are page-sized (a debug build makes each one in milliseconds).
            fn until_within(&self, secs: u64, what: &str, mut holds: impl FnMut(&Served) -> bool) {
                let end = Instant::now() + Duration::from_secs(secs);
                while !holds(self) {
                    assert!(Instant::now() < end, "timed out waiting for: {what}");
                    std::thread::sleep(Duration::from_millis(5));
                }
            }

            fn live(&self) -> usize {
                self.live.load(Ordering::SeqCst)
            }

            fn queued(&self) -> usize {
                self.queued.load(Ordering::SeqCst)
            }

            fn peak(&self) -> usize {
                self.peak.load(Ordering::SeqCst)
            }

            fn parked(&self) -> usize {
                self.counts.0.load(Ordering::SeqCst)
            }

            fn outstanding(&self) -> usize {
                self.counts.1.load(Ordering::SeqCst)
            }
        }

        fn served(peer: PeerUser) -> Served {
            let dir = tempfile::tempdir().unwrap();
            let path = fresh_address(dir.path());
            let listener = Os::bind(&path).unwrap();
            let (tx, rx) = mpsc::channel::<Heard>();
            let forwarded = StdArc::new(AtomicUsize::new(0));
            let counts = StdArc::new((AtomicUsize::new(0), AtomicUsize::new(0)));
            let gone = StdArc::new(AtomicBool::new(false));
            let count = StdArc::clone(&forwarded);
            let closed = StdArc::new(AtomicUsize::new(0));
            let closed_count = StdArc::clone(&closed);
            let discard = StdArc::new(AtomicBool::new(false));
            let discarding = StdArc::clone(&discard);
            let request_bytes = StdArc::new(AtomicUsize::new(0));
            let bytes = StdArc::clone(&request_bytes);
            let gone_flag = StdArc::clone(&gone);
            let forward_tx = Mutex::new(tx.clone());
            let forward: Forward = Arc::new(move |event| {
                if gone_flag.load(Ordering::SeqCst) {
                    return false;
                }
                if let Event::Request(req) = &event {
                    count.fetch_add(1, Ordering::SeqCst);
                    bytes.fetch_add(req.cmd.len() + req.params.get().len(), Ordering::SeqCst);
                } else if matches!(event, Event::Closed(_)) {
                    closed_count.fetch_add(1, Ordering::SeqCst);
                }
                forward_tx
                    .lock()
                    .map(|tx| tx.send(Heard::Event(event)).is_ok())
                    .unwrap_or(false)
            });
            let published = StdArc::clone(&counts);
            let queued = StdArc::new(AtomicUsize::new(0));
            let peak = StdArc::new(AtomicUsize::new(0));
            let (seen_queued, seen_peak) = (StdArc::clone(&queued), StdArc::clone(&peak));
            let hold = StdArc::new(AtomicBool::new(false));
            let held = StdArc::clone(&hold);
            std::thread::spawn(move || {
                let mut fake = Fake::default();
                let mut router = Router::default();
                while let Ok(first) = rx.recv() {
                    while held.load(Ordering::SeqCst) {
                        std::thread::sleep(Duration::from_millis(1));
                    }
                    // Everything that is queued now, the requests of different connections side by side
                    // (the first of each, then the second of each...), as if they had arrived together.
                    let mut batch = vec![first];
                    batch.extend(rx.try_iter());
                    let mut seen: std::collections::HashMap<ConnId, usize> =
                        std::collections::HashMap::new();
                    let mut ordered: Vec<(usize, Heard)> = batch
                        .into_iter()
                        .map(|heard| {
                            let place = match &heard {
                                Heard::Event(Event::Request(r)) => {
                                    let n = seen.entry(r.conn).or_insert(0);
                                    *n += 1;
                                    *n
                                }
                                // Not a request (a connection ended, an answer is delivered): after them.
                                _ => usize::MAX,
                            };
                            (place, heard)
                        })
                        .collect();
                    ordered.sort_by_key(|(place, _)| *place);
                    for (_, heard) in ordered {
                        if discarding.load(Ordering::SeqCst) {
                            drop(heard);
                            continue;
                        }
                        match heard {
                            Heard::Event(event) => router.event(event, &mut fake),
                            Heard::Deliver(id, answer) => router.deliver(id, answer),
                        }
                        published.0.store(router.parked(), Ordering::SeqCst);
                        published.1.store(router.outstanding(), Ordering::SeqCst);
                        seen_peak.fetch_max(seen_queued.load(Ordering::SeqCst), Ordering::SeqCst);
                    }
                }
            });
            let peers = Peers {
                user: peer,
                label: |_| None,
            };
            let live = serve(
                listener,
                Os::us().unwrap(),
                peers,
                forward,
                StdArc::clone(&queued),
            )
            .unwrap();
            Served {
                _dir: dir,
                path,
                live,
                queued,
                peak,
                forwarded,
                request_bytes,
                counts,
                inbox: tx,
                gone,
                hold,
                closed,
                discard,
            }
        }

        struct Client {
            stream: Stream,
            reader: BufReader<Stream>,
        }

        impl Client {
            fn connect(path: &Path) -> Client {
                let stream = connect(path).unwrap();
                if let Err(e) = stream.set_read_timeout(Some(Duration::from_secs(10))) {
                    // macOS refuses it on a connection the server closed already (another user's
                    // is, at once). Reading from one ends without a wait.
                    assert_eq!(e.kind(), std::io::ErrorKind::InvalidInput, "{e}");
                }
                let reader = BufReader::new(stream.try_clone().unwrap());
                Client { stream, reader }
            }

            fn send(&mut self, line: &str) {
                self.stream.write_all(line.as_bytes()).unwrap();
                self.stream.write_all(b"\n").unwrap();
            }

            /// The next line, or `None` at the end of the stream (or a reset).
            fn recv(&mut self) -> Option<Value> {
                let mut text = String::new();
                match self.reader.read_line(&mut text) {
                    Ok(0) | Err(_) => None,
                    Ok(_) => Some(serde_json::from_str(&text).unwrap()),
                }
            }
        }

        #[test]
        fn protocol_round_trip() {
            let s = served(Os::peer);
            let mut c = Client::connect(&s.path);
            c.send(r#"{"id":1,"cmd":"echo","params":{"url":"https://example.com/"}}"#);
            assert_eq!(
                c.recv(),
                Some(json!({ "id": 1, "ok": { "url": "https://example.com/" } }))
            );
            c.send(r#"{"id":2,"cmd":"tab.nope","params":{}}"#);
            assert_eq!(
                c.recv(),
                Some(
                    json!({ "id": 2, "err": { "code": "not-found", "message": "no command `tab.nope`" } })
                )
            );
            // Two requests in one write, two answers in order.
            c.send(
            "{\"id\":3,\"cmd\":\"echo\",\"params\":3}\n{\"id\":4,\"cmd\":\"echo\",\"params\":4}",
        );
            assert_eq!(c.recv(), Some(json!({ "id": 3, "ok": 3 })));
            assert_eq!(c.recv(), Some(json!({ "id": 4, "ok": 4 })));
            // A second client at the same time.
            let mut d = Client::connect(&s.path);
            d.send(r#"{"id":1,"cmd":"echo","params":"d"}"#);
            assert_eq!(d.recv(), Some(json!({ "id": 1, "ok": "d" })));
            assert_eq!(s.live(), 2);
        }

        fn other_user(_: &Stream) -> io::Result<User> {
            // A uid and a SID that are nobody's here.
            Ok("4294967294".parse().unwrap())
        }

        fn no_user(_: &Stream) -> io::Result<User> {
            Err(io::Error::other("no peer"))
        }

        #[test]
        fn a_connection_of_another_user_is_rejected() {
            let peers: [PeerUser; 2] = [other_user, no_user];
            for peer in peers {
                let s = served(peer);
                let mut c = Client::connect(&s.path);
                // Closed before anything is read: the request goes nowhere and nothing comes back,
                // not even a `busy` line, and the refused connection takes no place.
                let _maybe_closed = c
                    .stream
                    .write_all(b"{\"id\":1,\"cmd\":\"echo\",\"params\":1}\n");
                assert_eq!(c.recv(), None);
                assert_eq!(s.forwarded.load(Ordering::SeqCst), 0);
                assert_eq!(s.live(), 0);
            }
        }

        #[test]
        fn malformed_line_keeps_connection() {
            let s = served(Os::peer);
            let mut c = Client::connect(&s.path);
            for bad in [
                "not json",
                r#"{"id":1,"params":{}}"#,
                r#"{"id":1,"cmd":"echo"}"#,
            ] {
                c.send(bad);
                let got = c.recv().unwrap();
                assert_eq!(got["id"], Value::Null, "{bad}");
                assert_eq!(got["err"]["code"], "bad-params", "{bad}");
            }
            // Blank lines are skipped.
            c.send("");
            c.send(r#"{"id":8,"cmd":"echo","params":"still here"}"#);
            assert_eq!(c.recv(), Some(json!({ "id": 8, "ok": "still here" })));
        }

        /// The biggest request a script has any reason to send: `download.startForTest` with every
        /// field at its cap (`from` 8 KiB, `name` 1 KiB, `path` 4 KiB, the engine's `MAX_*_BYTES`). With
        /// `escaped`, the name and path are two-byte characters each written as a six-byte `\uXXXX`
        /// escape, as a client that escapes everything would (a worst case no real client sends).
        fn largest_legitimate_request(escaped: bool) -> String {
            let text = |bytes: usize| {
                if escaped {
                    "\\u00e9".repeat(bytes / 2)
                } else {
                    "n".repeat(bytes)
                }
            };
            format!(
                r#"{{"id":18446744073709551615,"cmd":"download.startForTest","params":{{"from":"https://a.example/{}","name":"{}","path":"{}"}}}}"#,
                "x".repeat(8 * 1024 - 22),
                text(1024),
                text(4 * 1024),
            )
        }

        /// The doc of `MAX_LINE` says what it leaves out: a full host set of long names is over it, a
        /// realistic one is not. This keeps that sentence true.
        #[test]
        fn a_full_host_set_of_long_names_is_over_the_line_cap_and_a_realistic_one_is_not() {
            let set = |len: usize| {
                let host = format!("{}.test", "a".repeat(len - ".test".len()));
                json!({ "id": 1, "cmd": "settings.setForTest",
                    "params": { "key": "popup_sites", "value": vec![host; 200] } })
                .to_string()
            };
            assert!(set(250).len() > MAX_LINE, "{}", set(250).len());
            assert!(set(250).len() < 60 * 1024);
            assert!(set(25).len() < MAX_LINE, "{}", set(25).len());
        }

        #[test]
        fn the_line_cap_is_just_above_the_largest_legitimate_request() {
            let plain = largest_legitimate_request(false).len();
            let escaped = largest_legitimate_request(true).len();
            assert!(
                plain > 13 * 1024 && escaped > 23 * 1024,
                "{plain} {escaped}"
            );
            // The worst request fits, even all escaped; the plain one with more than twice the room.
            assert!(MAX_LINE > escaped, "{MAX_LINE} <= {escaped}");
            assert!(MAX_LINE >= 2 * plain, "{MAX_LINE} < 2 x {plain}");
            // And the cap is small enough that the requests the socket can hold fit in 64 MiB: on each
            // connection, the `MAX_IN_FLIGHT` requests in flight, the request parsed and waiting for
            // room, and the line being read (a buffer that may have doubled) next to the request
            // parsed from it, which are three more lines at most.
            let per_connection = MAX_IN_FLIGHT * MAX_LINE + 3 * MAX_LINE;
            assert!(
                MAX_CONNECTIONS * per_connection <= 64 << 20,
                "{} bytes",
                MAX_CONNECTIONS * per_connection
            );
            assert_eq!(MAX_REQUEST_BYTES, MAX_CONNECTIONS * per_connection);
        }

        /// A request line of exactly `len` bytes whose params are an array of zeros, with the spacing
        /// of a client that is not careful: `[0, 0, 0, ...]`. Parsed into a `serde_json::Value` it is
        /// 16 times its size (a `Value` is 32 bytes for each 3-byte element) and built twice.
        fn hostile_line(len: usize) -> String {
            let head = r#"{"id":1,"cmd":"x","params":["#;
            let tail = "0]}";
            let zeros = (len - head.len() - tail.len()) / 3;
            let line = format!("{head}{}{tail}", "0, ".repeat(zeros));
            // Pad with JSON whitespace to the exact length.
            format!("{line}{}", " ".repeat(len - line.len()))
        }

        /// What this shows: the params come out as the exact text that went in (spacing and key order
        /// kept, which a tree written back would lose), at most the line's length, and the line is
        /// still checked to be JSON. What it cannot show: that no tree is built and dropped on the way
        /// (that is by construction; a counting allocator needs `unsafe`, which R8 forbids here).
        #[test]
        fn the_params_of_a_request_are_kept_as_the_text_that_came_not_as_a_tree() {
            // Irregular spacing and key order survive: a `Value` written back would not have them.
            let params = r#"{ "b" : [1 ,2,  3] ,"a":  null }"#;
            let text = format!(r#"{{"id":3,"cmd":"echo","params":{params} }}"#);
            let wire = parse_line(text.as_bytes()).unwrap();
            assert_eq!(wire.params.get(), params);
            // The hostile line at the cap: the params are text of at most the line's own length.
            let hostile = hostile_line(MAX_LINE);
            assert_eq!(hostile.len(), MAX_LINE);
            let wire = parse_line(hostile.as_bytes()).unwrap();
            assert!(wire.params.get().len() < MAX_LINE);
            assert!(wire.params.get().starts_with("[0, 0, 0,"));
            // Still checked to be JSON, and only an object is a request.
            assert!(parse_line(br#"{"id":1,"cmd":"x","params":[0,}"#).is_err());
            assert!(parse_line(br#"  [1,"x",{}]"#).is_err());
            assert!(parse_line(br#"{"id":1,"cmd":"x","params":{} } trailing"#).is_err());
            // Nesting past serde_json's limit of 128 is not looked at by the check that the text is
            // JSON (it keeps no tree, only a scratch stack of a byte for each level), so the reader passes it on; the request
            // is refused where the tree is built, on the main thread, and the command never runs.
            let deep = format!(
                r#"{{"id":9,"cmd":"echo","params":{}{}}}"#,
                "[".repeat(200),
                "]".repeat(200)
            );
            let wire = parse_line(deep.as_bytes()).unwrap();
            let (tx, rx) = mpsc::sync_channel(WRITER_QUEUE);
            let req = Request {
                conn: CONN,
                cmd: wire.cmd,
                params: wire.params,
                reply: Responder::new(wire.id, tx, ConnState::detached()),
                peer: None,
            };
            let mut fake = Fake::default();
            Router::default().handle(req, &mut fake);
            let got = line(&rx);
            assert_eq!(
                (got["id"].clone(), got["err"]["code"].clone()),
                (json!(9), json!("bad-params"))
            );
            assert!(fake.ran.is_empty());
        }

        /// Whole-branch review WA-6: the main thread looks the command up before it builds a params tree,
        /// so a flood of `{"cmd":"x","params":[0,0,...]}` costs it a lookup, not a parse each. A known
        /// command builds exactly one tree.
        #[test]
        fn an_unknown_command_is_answered_before_any_params_tree_is_built() {
            let hostile = hostile_line(MAX_LINE);
            let wire = parse_line(hostile.as_bytes()).unwrap();
            assert!(wire.params.get().len() > MAX_LINE / 2);
            let (tx, rx) = mpsc::sync_channel(WRITER_QUEUE);
            let req = Request {
                conn: CONN,
                cmd: wire.cmd,
                params: wire.params,
                reply: Responder::new(wire.id, tx, ConnState::detached()),
                peer: None,
            };
            let mut fake = Fake::default();
            let mut router = Router::default();
            router.handle(req, &mut fake);
            let got = line(&rx);
            assert_eq!(
                (got["id"].clone(), got["err"]["code"].clone()),
                (json!(1), json!("not-found"))
            );
            assert_eq!(got["err"]["message"], "no command `x`");
            assert_eq!(
                router.trees_built(),
                0,
                "a tree was built for a command that is not there"
            );
            assert!(fake.ran.is_empty(), "the target was asked to run it");
            // A command that is there: one tree, built for it alone.
            let (req, rx) = request(2, "echo");
            router.handle(req, &mut fake);
            assert_eq!(line(&rx), json!({ "id": 2, "ok": { "n": 2 } }));
            assert_eq!(router.trees_built(), 1);
            // A request refused at the cap is not parsed either.
            let mut full = Router::default();
            for id in 0..parked_cap() {
                let (req, _rx) = request(id, "later");
                full.handle(req, &mut fake);
            }
            let before = full.trees_built();
            let (req, rx) = request(9_999, "echo");
            full.handle(req, &mut fake);
            assert_eq!(line(&rx)["err"]["code"], "busy");
            assert_eq!(full.trees_built(), before);
        }

        #[test]
        fn a_hostile_line_at_the_cap_is_answered_and_the_connection_goes_on() {
            let s = served(Os::peer);
            let mut c = Client::connect(&s.path);
            c.send(&hostile_line(MAX_LINE));
            // The command is unknown to the fake browser, so the tree is built on the main thread and
            // the request is refused there, not on the reader.
            let got = c.recv().unwrap();
            assert_eq!(got["id"], 1);
            assert_eq!(got["err"]["code"], "not-found");
            c.send(r#"{"id":2,"cmd":"echo","params":[1, 2]}"#);
            assert_eq!(c.recv(), Some(json!({ "id": 2, "ok": [1, 2] })));
        }

        /// Sixteen connections each send hostile lines at the cap while the main thread runs nothing:
        /// each connection gets 64 requests in, and no more are read. What is held is what
        /// `MAX_REQUEST_BYTES` says: the text of 64 requests on each connection.
        #[test]
        fn requests_waiting_for_the_main_thread_hold_at_most_the_documented_bytes() {
            let s = served(Os::peer);
            s.hold.store(true, Ordering::SeqCst);
            let line = hostile_line(MAX_LINE);
            let mut clients: Vec<Stream> = Vec::new();
            for _ in 0..MAX_CONNECTIONS {
                let stream = connect(&s.path).unwrap();
                let mut writer = stream.try_clone().unwrap();
                let payload = format!("{line}\n").repeat(MAX_IN_FLIGHT + 40);
                // Blocks once the server stops reading (that is the backpressure); ends when the
                // connection is closed at the end of the test.
                std::thread::spawn(move || {
                    let _closed = writer.write_all(payload.as_bytes());
                });
                clients.push(stream);
            }
            let per_connection = MAX_IN_FLIGHT;
            s.until("every connection has its 64 requests in", |s| {
                s.forwarded.load(Ordering::SeqCst) >= MAX_CONNECTIONS * per_connection
            });
            // No more come while they wait: give the readers time to prove it.
            std::thread::sleep(Duration::from_millis(300));
            let forwarded = s.forwarded.load(Ordering::SeqCst);
            assert_eq!(forwarded, MAX_CONNECTIONS * per_connection);
            let held = s.request_bytes.load(Ordering::SeqCst);
            assert!(
                held <= MAX_CONNECTIONS * per_connection * MAX_LINE,
                "{held}"
            );
            assert!(held <= MAX_REQUEST_BYTES, "{held} > {MAX_REQUEST_BYTES}");
            // The requests really are the size of the lines (the text is kept whole).
            assert!(
                held > MAX_CONNECTIONS * per_connection * (MAX_LINE - 100),
                "{held}"
            );
            s.hold.store(false, Ordering::SeqCst);
            for client in &clients {
                Os::end(client);
            }
        }

        /// Whole-branch review WA-1: a client that sends 64 requests and a malformed line and closes,
        /// again and again, while the main thread lags. The connection's slot used to be given back as
        /// soon as its two threads ended, whatever was still queued for the main thread, so each cycle
        /// queued 64 more requests (200 cycles: 12,800). The slot lives as long as the connection's
        /// last request, so the queue holds what `MAX_CONNECTIONS` connections can have in flight and
        /// the next connection is told `busy`.
        #[test]
        fn a_client_that_recycles_connections_cannot_queue_more_than_the_cap_while_the_main_thread_lags()
         {
            let s = served(Os::peer);
            s.hold.store(true, Ordering::SeqCst);
            let line = hostile_line(MAX_LINE);
            let mut payload = format!("{line}\n").repeat(MAX_IN_FLIGHT);
            payload.push_str("x\n");
            // Polls `what` for `ms` milliseconds; did it hold?
            let within = |ms: u64, what: &dyn Fn() -> bool| {
                let end = Instant::now() + Duration::from_millis(ms);
                while !what() {
                    if Instant::now() >= end {
                        return false;
                    }
                    std::thread::sleep(Duration::from_millis(1));
                }
                true
            };
            let mut cycles = 0_usize;
            for _ in 0..200 {
                // A server that stays full (its slots are held by queued requests) is the bound
                // holding: the next connection would only be told `busy`.
                if !within(50, &|| s.live() < MAX_CONNECTIONS) {
                    break;
                }
                let before = s.forwarded.load(Ordering::SeqCst);
                let mut client = connect(&s.path).unwrap();
                // The write may fail on a connection that is refused: that is the point.
                let _written = client.write_all(payload.as_bytes());
                // Closed for real, at once: the answer to the malformed line has nowhere to go.
                drop(client);
                // Its 64 requests are in, then the malformed line is answered into a closed socket.
                let _in = within(200, &|| {
                    s.forwarded.load(Ordering::SeqCst) >= before + MAX_IN_FLIGHT
                });
                std::thread::sleep(Duration::from_millis(3));
                cycles += 1;
            }
            std::thread::sleep(Duration::from_millis(300));
            let forwarded = s.forwarded.load(Ordering::SeqCst);
            assert!(
                forwarded <= MAX_CONNECTIONS * MAX_IN_FLIGHT,
                "{forwarded} requests queued by connections that were closed ({cycles} cycles)"
            );
            let held = s.request_bytes.load(Ordering::SeqCst);
            assert!(held <= MAX_REQUEST_BYTES, "{held} > {MAX_REQUEST_BYTES}");
            // The main thread catches up: every request is answered or dropped and every slot is free.
            s.hold.store(false, Ordering::SeqCst);
            s.until("every slot is given back", |s| s.live() == 0);
        }

        #[test]
        fn oversized_line_closes_connection() {
            let s = served(Os::peer);
            // A line of exactly MAX_LINE bytes is read (the padding is JSON whitespace).
            let mut c = Client::connect(&s.path);
            let req = r#"{"id":1,"cmd":"echo","params":"max"}"#;
            let padded = format!("{req}{}", " ".repeat(MAX_LINE - req.len()));
            assert_eq!(padded.len(), MAX_LINE);
            c.send(&padded);
            assert_eq!(c.recv(), Some(json!({ "id": 1, "ok": "max" })));
            // One byte more: the client is told why (`bad-params`, no id, a request that is not
            // one), and then the connection is closed: the next request is not answered.
            let mut c = Client::connect(&s.path);
            let writer = c.stream.try_clone().unwrap();
            let sent = std::thread::spawn(move || {
                let mut writer = writer;
                let long = vec![b'x'; MAX_LINE + 1];
                // Fails once the server has closed: that is the point.
                let _closed = writer.write_all(&long).and_then(|()| {
                    writer.write_all(b"\n{\"id\":2,\"cmd\":\"echo\",\"params\":2}\n")
                });
            });
            let told = c.recv().expect("an answer before the close");
            assert_eq!(told["id"], Value::Null);
            assert_eq!(told["err"]["code"], "bad-params");
            let why = told["err"]["message"].as_str().unwrap_or_default();
            assert!(
                why.contains("32768") && why.contains("closing"),
                "the answer says why: {why}"
            );
            assert_eq!(c.recv(), None, "and then the connection is closed");
            sent.join().unwrap();
            assert_eq!(s.forwarded.load(Ordering::SeqCst), 1);
            // The one that was closed gives its place back (the first client is still open).
            s.until("the closed connection's slot is given back", |s| {
                s.live() == 1
            });
        }

        /// The 16th connection is admitted, the 17th is answered with one `busy` line and closed (its
        /// request is never read); a place freed by a closed connection is taken by the next one.
        #[test]
        fn connection_cap_busy() {
            let s = served(Os::peer);
            let mut clients: Vec<Client> = Vec::new();
            for i in 0..u64::try_from(MAX_CONNECTIONS).unwrap() {
                let mut c = Client::connect(&s.path);
                c.send(&format!(r#"{{"id":{i},"cmd":"echo","params":{i}}}"#));
                assert_eq!(c.recv(), Some(json!({ "id": i, "ok": i })), "client {i}");
                clients.push(c);
            }
            assert_eq!(s.live(), MAX_CONNECTIONS);
            let seen = s.forwarded.load(Ordering::SeqCst);
            // The 17th: one `busy` line with a null id, then the end. Exactly this shape.
            let mut seventeenth = Client::connect(&s.path);
            let mut text = String::new();
            seventeenth.reader.read_line(&mut text).unwrap();
            assert!(
                text.ends_with('\n') && text.matches('\n').count() == 1,
                "{text:?}"
            );
            assert_eq!(
                serde_json::from_str::<Value>(&text).unwrap(),
                json!({ "id": null, "err": {
                "code": "busy",
                "message": "too many connections (16 are open): try again later",
            } })
            );
            assert_eq!(seventeenth.recv(), None);
            // Nothing it sends is read.
            let _maybe_closed = seventeenth
                .stream
                .write_all(b"{\"id\":99,\"cmd\":\"echo\",\"params\":99}\n");
            assert_eq!(
                s.forwarded.load(Ordering::SeqCst),
                seen,
                "a refused request ran"
            );
            assert_eq!(s.live(), MAX_CONNECTIONS);
            // The others are untouched.
            clients[0].send(r#"{"id":50,"cmd":"echo","params":"still"}"#);
            assert_eq!(clients[0].recv(), Some(json!({ "id": 50, "ok": "still" })));
            // One closes; its place comes back; a new connection is admitted and answered.
            drop(clients.remove(3));
            s.until("a place is free", |s| s.live() == MAX_CONNECTIONS - 1);
            let mut again = Client::connect(&s.path);
            again.send(r#"{"id":1,"cmd":"echo","params":"in"}"#);
            assert_eq!(again.recv(), Some(json!({ "id": 1, "ok": "in" })));
            assert_eq!(s.live(), MAX_CONNECTIONS);
            // Everything closed: nothing is left counted (no leak).
            drop(again);
            clients.clear();
            s.until("all places are free", |s| s.live() == 0);
        }

        /// Whichever way a connection ends, its place is given back.
        #[test]
        fn connection_count_decrements_on_every_exit_path() {
            let s = served(Os::peer);
            // The client closes after a request.
            let mut c = Client::connect(&s.path);
            c.send(r#"{"id":1,"cmd":"echo","params":1}"#);
            assert!(c.recv().is_some());
            assert_eq!(s.live(), 1);
            drop(c);
            s.until("close", |s| s.live() == 0);
            // The client closes in the middle of a line.
            let mut c = Client::connect(&s.path);
            c.stream.write_all(b"{\"id\":1,\"cmd\":\"ec").unwrap();
            s.until("one open", |s| s.live() == 1);
            drop(c);
            s.until("close in a line", |s| s.live() == 0);
            // The client closes with a command waiting.
            let mut c = Client::connect(&s.path);
            c.send(r#"{"id":1,"cmd":"later","params":{}}"#);
            s.until("parked", |s| s.parked() == 1);
            drop(c);
            s.until("close with a request waiting", |s| s.live() == 0);
            // An oversized line.
            let mut c = Client::connect(&s.path);
            c.send(r#"{"id":1,"cmd":"echo","params":1}"#);
            assert!(c.recv().is_some());
            assert_eq!(s.live(), 1);
            let mut writer = c.stream.try_clone().unwrap();
            let sent = std::thread::spawn(move || {
                // Fails once the server has closed.
                let _closed = writer.write_all(&vec![b'x'; MAX_LINE + 1]);
            });
            s.until("oversized line", |s| s.live() == 0);
            sent.join().unwrap();
            drop(c);
            // A client that sends and never reads: its answers fill the writer's queue and the
            // connection is closed, and its place given back.
            let stream = connect(&s.path).unwrap();
            let mut writer = stream.try_clone().unwrap();
            let flood = std::thread::spawn(move || {
                let padding = "y".repeat(2_000);
                for id in 0..20_000_u64 {
                    let line =
                        format!("{{\"id\":{id},\"cmd\":\"echo\",\"params\":\"{padding}\"}}\n");
                    if writer.write_all(line.as_bytes()).is_err() {
                        break;
                    }
                }
            });
            s.until("a client that never reads is closed", |s| {
                s.live() == 0 && s.forwarded.load(Ordering::SeqCst) > 100
            });
            flood.join().unwrap();
            drop(stream);
            // A browser that is gone: the reader closes the connection when it cannot forward.
            s.gone.store(true, Ordering::SeqCst);
            let mut c = Client::connect(&s.path);
            c.send(r#"{"id":1,"cmd":"echo","params":1}"#);
            // The request is dropped unanswered, which tells the client `internal` if its writer gets the
            // line out before the connection is shut down; either way the connection ends.
            while let Some(line) = c.recv() {
                assert_eq!(line["err"]["code"], "internal", "{line}");
            }
            s.until("a browser that is gone", |s| s.live() == 0);
            // A connection refused for its uid takes no place (see `a_connection_of_another_user_is_rejected`), and
            // neither does one refused as `busy` (see `connection_cap_busy`).
        }

        /// The router drops what a closed connection parked, through the socket's own events.
        #[test]
        fn closed_connection_drops_parked_over_the_socket() {
            let s = served(Os::peer);
            let mut waiting = Client::connect(&s.path);
            for i in 1..=3 {
                waiting.send(&format!(r#"{{"id":{i},"cmd":"later","params":{{}}}}"#));
            }
            s.until("three parked", |s| s.parked() == 3);
            let mut other = Client::connect(&s.path);
            other.send(r#"{"id":1,"cmd":"later","params":{}}"#);
            s.until("four parked", |s| s.parked() == 4);
            drop(waiting);
            s.until("the closed connection's requests are dropped", |s| {
                s.parked() == 1
            });
            // They still count until their answers land (Fake's ids are 1, 2, 3 for the first three).
            assert_eq!(s.outstanding(), 4);
            for id in 1..=3 {
                s.inbox
                    .send(Heard::Deliver(ReplyId(id), Ok(json!("late"))))
                    .unwrap();
            }
            s.until("the late answers are dropped", |s| s.outstanding() == 1);
            // The other connection got none of them; its own answer (id 4) still comes.
            s.inbox
                .send(Heard::Deliver(ReplyId(4), Ok(json!("mine"))))
                .unwrap();
            assert_eq!(other.recv(), Some(json!({ "id": 1, "ok": "mine" })));
            assert_eq!(s.outstanding(), 0);
        }

        // ---- the byte budgets for queued answers --------------------------------------------------

        /// What a queued answer costs is charged to its connection and to the process when it is queued, and
        /// given back exactly once when it is written or dropped (the same two numbers, never below the sum
        /// of what is still queued, never wrapped).
        #[test]
        fn queued_bytes_are_charged_and_given_back_exactly_once() {
            let all = StdArc::new(AtomicUsize::new(0));
            let a = ConnState::detached_with(StdArc::clone(&all));
            let b = ConnState::detached_with(StdArc::clone(&all));
            let a1 = a.charge("a".repeat(100)).unwrap();
            let a2 = a.charge("a".repeat(200)).unwrap();
            let b1 = b.charge("b".repeat(300)).unwrap();
            assert_eq!(
                (a.queued(), b.queued(), all.load(Ordering::SeqCst)),
                (300, 300, 600)
            );
            // Each drop gives back its own bytes, once: the counts are exact at every step.
            drop(a1);
            assert_eq!(
                (a.queued(), b.queued(), all.load(Ordering::SeqCst)),
                (200, 300, 500)
            );
            drop(b1);
            assert_eq!(
                (a.queued(), b.queued(), all.load(Ordering::SeqCst)),
                (200, 0, 200)
            );
            drop(a2);
            assert_eq!(
                (a.queued(), b.queued(), all.load(Ordering::SeqCst)),
                (0, 0, 0)
            );
            // A line that is not charged (a `bad-params` answer) costs nothing to drop.
            drop(Queued::uncharged("x".to_owned()));
            assert_eq!(all.load(Ordering::SeqCst), 0);
        }

        /// Over a connection's budget, or the process's, an answer is refused (its connection is closed
        /// by the caller); one that is the only thing queued for its connection is accepted whatever its
        /// size, so a single big `page.text` still reaches a reading client.
        #[test]
        fn an_answer_over_a_byte_budget_is_refused_unless_it_is_alone() {
            let all = StdArc::new(AtomicUsize::new(0));
            let one = ConnState::detached_with(StdArc::clone(&all));
            // Alone: bigger than both budgets, accepted. Nothing more fits next to it.
            let big = one.charge("x".repeat(MAX_QUEUED_BYTES_ALL + 1)).unwrap();
            assert!(one.charge("y".to_owned()).is_err());
            // The refused line left no charge behind.
            assert_eq!(all.load(Ordering::SeqCst), MAX_QUEUED_BYTES_ALL + 1);
            drop(big);
            assert_eq!((one.queued(), all.load(Ordering::SeqCst)), (0, 0));
            // The connection's own budget: filled, then one byte over is refused; room again once written.
            let first = one.charge("x".repeat(MAX_QUEUED_BYTES)).unwrap();
            assert!(one.charge("y".to_owned()).is_err());
            drop(first);
            assert!(one.charge("y".to_owned()).is_ok());
            // The process's budget: connections that each fit their own, together over the process's.
            let all = StdArc::new(AtomicUsize::new(0));
            let each = MAX_QUEUED_BYTES_ALL / MAX_QUEUED_BYTES;
            let conns: Vec<Arc<ConnState>> = (0..each + 1)
                .map(|_| ConnState::detached_with(StdArc::clone(&all)))
                .collect();
            let held: Vec<Queued> = conns[..each]
                .iter()
                .map(|c| c.charge("x".repeat(MAX_QUEUED_BYTES)).unwrap())
                .collect();
            assert_eq!(all.load(Ordering::SeqCst), MAX_QUEUED_BYTES_ALL);
            // A connection with nothing queued gets its first answer in; its second is over the process's.
            let extra = &conns[each];
            let first = extra.charge("x".repeat(10)).unwrap();
            assert!(extra.charge("y".to_owned()).is_err());
            drop(first);
            drop(held);
            assert_eq!(all.load(Ordering::SeqCst), 0);
        }

        /// Over the byte budget an answer closes its connection exactly as a full queue does: the answer
        /// is dropped, the connection is closed, and nothing stays charged.
        #[test]
        fn an_answer_over_the_byte_budget_closes_the_connection_like_a_full_queue() {
            let all = StdArc::new(AtomicUsize::new(0));
            let state = ConnState::detached_with(StdArc::clone(&all));
            let (tx, rx) = mpsc::sync_channel(WRITER_QUEUE);
            let piece = MAX_QUEUED_BYTES / 4;
            let responders: Vec<Responder> = (0..6_u64)
                .map(|id| {
                    assert!(state.acquire());
                    Responder::new(id, tx.clone(), Arc::clone(&state))
                })
                .collect();
            // Answers of a quarter of the budget: four fit (the fourth reaches it, and the 4 x 16 byte
            // envelopes of the JSON make it a little over, so the third is the last that surely fits).
            for (id, responder) in responders.into_iter().enumerate() {
                responder.answer(Ok(Value::String("x".repeat(piece - 64 * (id + 1)))));
            }
            let queued: Vec<Queued> = rx.try_iter().collect();
            assert!(
                !queued.is_empty() && queued.len() < 6,
                "{} queued",
                queued.len()
            );
            assert!(!state.acquire(), "the connection was not closed");
            let bytes: usize = queued.iter().map(|q| q.line.len()).sum();
            assert_eq!(state.queued(), bytes);
            assert!(bytes <= MAX_QUEUED_BYTES);
            // Dropped (by a writer that ended, say): all of it is given back.
            drop(queued);
            drop(rx);
            assert_eq!((state.queued(), all.load(Ordering::SeqCst)), (0, 0));
        }

        /// A client's requests for page-sized answers, `count` of them with ids from 1, written without
        /// reading: its socket, and the thread that writes them (which ends when the writes fail or time
        /// out: a server that stops reading, or closes, must not hang a test).
        fn send_bigs(
            path: &Path,
            count: u64,
            bytes: usize,
        ) -> (Stream, std::thread::JoinHandle<()>) {
            let stream = connect(path).unwrap();
            let mut writer = stream.try_clone().unwrap();
            writer
                .set_write_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            let sender = std::thread::spawn(move || {
                for id in 1..=count {
                    let line = format!(
                        "{{\"id\":{id},\"cmd\":\"big\",\"params\":{{\"bytes\":{bytes}}}}}\n"
                    );
                    if writer.write_all(line.as_bytes()).is_err() {
                        break;
                    }
                }
            });
            (stream, sender)
        }

        /// One connection that never reads, asking for answers of 512 KB: it is closed at its byte budget
        /// (a few answers, not the 128 the queue's line limit alone would allow, 64 MiB), the main thread
        /// still runs, and everything charged is given back.
        #[test]
        fn a_connection_that_never_reads_is_closed_at_its_byte_budget() {
            let s = served(Os::peer);
            let size = 512 * 1024;
            let (stream, sender) = send_bigs(&s.path, 300, size);
            s.until("it was read", |s| s.forwarded.load(Ordering::SeqCst) > 0);
            s.until("it is closed", |s| s.live() == 0);
            // Bounded by its budget and the one answer that crossed it.
            assert!(
                s.peak() <= MAX_QUEUED_BYTES + size + 4096,
                "{} bytes were queued for one connection",
                s.peak()
            );
            s.until("everything is given back", |s| s.queued() == 0);
            drop(stream);
            sender.join().unwrap();
        }

        /// The reviewer's flood: `page.text` of a 1 MB page, never read, over several connections: what is
        /// queued stays under the process's budget (plus one answer each that was alone), where the line
        /// limit alone allowed 128 answers per connection (12 x 64 MiB here).
        #[test]
        fn page_sized_answers_never_read_over_several_connections_stay_under_the_budget() {
            let s = served(Os::peer);
            let size = 512 * 1024;
            let connections = 12;
            // The main thread waits until every connection has its requests queued (each reader stops at
            // `MAX_IN_FLIGHT`), so the answers are made side by side, not one connection after another.
            s.hold.store(true, Ordering::SeqCst);
            let floods: Vec<_> = (0..connections)
                .map(|_| send_bigs(&s.path, 300, size))
                .collect();
            s.until("every connection has its requests queued", |s| {
                s.forwarded.load(Ordering::SeqCst) >= connections * MAX_IN_FLIGHT
            });
            s.hold.store(false, Ordering::SeqCst);
            // What the test is about ends when the budgets have closed every connection (a closed one
            // refuses what is made for it, so nothing more is queued: the peak is final). That takes the
            // few answers each connection's 4 MiB holds, not the 768 requests still queued behind them, so
            // the wait is on that event and not on how fast a debug build makes 384 MiB of answers.
            s.until_within(60, "every connection was closed by a budget", |s| {
                s.closed.load(Ordering::SeqCst) == connections
            });
            let bound = MAX_QUEUED_BYTES_ALL + connections * size + 4096;
            assert!(
                s.peak() <= bound,
                "{} bytes were queued over {connections} connections; the bound is {bound}",
                s.peak()
            );
            // The process's budget did something: the connections' own budgets together are more.
            assert!(connections * MAX_QUEUED_BYTES > MAX_QUEUED_BYTES_ALL);
            // The rest of the queue is dropped, not run: every request is answered `internal` into a
            // closed connection and each connection's place is given back.
            s.discard.store(true, Ordering::SeqCst);
            s.until_within(30, "everything is given back", |s| {
                s.queued() == 0 && s.live() == 0
            });
            for (stream, sender) in floods {
                drop(stream);
                sender.join().unwrap();
            }
        }

        /// A client that reads gets what it asks for: an answer bigger than both budgets, alone, and several
        /// big ones asked together, whose queue drains as the client reads.
        #[test]
        fn a_reading_client_still_gets_a_large_answer() {
            let s = served(Os::peer);
            let mut c = Client::connect(&s.path);
            let huge = MAX_QUEUED_BYTES_ALL + (1 << 20);
            c.send(&format!(
                r#"{{"id":1,"cmd":"big","params":{{"bytes":{huge}}}}}"#
            ));
            let got = c.recv().unwrap();
            assert_eq!(got["id"], 1);
            assert_eq!(got["ok"].as_str().map(str::len), Some(huge));
            // Four asked together, 1 MiB each, all read.
            for id in 2..=5 {
                c.send(&format!(
                    r#"{{"id":{id},"cmd":"big","params":{{"bytes":{}}}}}"#,
                    1 << 20
                ));
            }
            for _ in 2..=5 {
                let got = c.recv().unwrap();
                assert_eq!(got["ok"].as_str().map(str::len), Some(1 << 20));
            }
            s.until("everything is given back", |s| s.queued() == 0);
            assert_eq!(s.live(), 1);
        }

        /// Task 17 (B2): an answer over the connection's budget, accepted alone, stops counting once its
        /// writer has taken it off the queue, so a small answer queued while it is still being written (a
        /// client that pipelines a big answer with another request) is not over the budget: the
        /// connection stays open and both answers arrive. What is queued counts as before.
        #[test]
        fn a_small_answer_behind_a_big_one_being_written_is_not_over_the_budget() {
            let s = served(Os::peer);
            let mut c = Client::connect(&s.path);
            let big = MAX_QUEUED_BYTES + (1 << 20);
            c.send(&format!(
                r#"{{"id":1,"cmd":"big","params":{{"bytes":{big}}}}}"#
            ));
            // The writer has taken the big line and is writing it: its first bytes can be read, and the
            // rest (5 MiB) does not fit in the socket's buffer while the client reads nothing.
            assert!(!c.reader.fill_buf().unwrap().is_empty());
            c.send(r#"{"id":2,"cmd":"echo","params":"small"}"#);
            let small = response_line(Some(2), &Ok(json!("small"))).len();
            s.until(
                "the small answer is queued, or the connection closed",
                |s| s.queued() == small || s.live() == 0,
            );
            assert_eq!(
                s.live(),
                1,
                "the connection was closed for the small answer"
            );
            let got = c.recv().unwrap();
            assert_eq!(
                (got["id"].clone(), got["ok"].as_str().map(str::len)),
                (json!(1), Some(big))
            );
            assert_eq!(c.recv(), Some(json!({ "id": 2, "ok": "small" })));
            s.until("everything is given back", |s| s.queued() == 0);
        }

        /// Whichever way a connection ends, what was charged for its queued answers is given back: it
        /// read them all and closed, it closed with them queued, the budget closed it.
        #[test]
        fn queued_bytes_return_to_zero_on_every_exit_path() {
            let s = served(Os::peer);
            let size = 256 * 1024;
            // It reads everything, then closes.
            let mut c = Client::connect(&s.path);
            for id in 1..=3 {
                c.send(&format!(
                    r#"{{"id":{id},"cmd":"big","params":{{"bytes":{size}}}}}"#
                ));
                assert_eq!(c.recv().unwrap()["ok"].as_str().map(str::len), Some(size));
            }
            drop(c);
            s.until("read and closed", |s| s.live() == 0 && s.queued() == 0);
            // It asks for a lot, reads nothing, and closes with answers queued.
            let (stream, sender) = send_bigs(&s.path, 40, size);
            s.until("answers are queued", |s| s.queued() > 0);
            // Its requests are all written (they are short), so dropping the socket closes it for real.
            sender.join().unwrap();
            drop(stream);
            s.until("closed with answers queued", |s| {
                s.live() == 0 && s.queued() == 0
            });
            // The budget closes it.
            let before = s.forwarded.load(Ordering::SeqCst);
            let (stream, sender) = send_bigs(&s.path, 300, size);
            s.until("it was read", |s| {
                s.forwarded.load(Ordering::SeqCst) > before + 4
            });
            s.until("closed by the budget", |s| s.live() == 0 && s.queued() == 0);
            sender.join().unwrap();
            drop(stream);
            assert_eq!(s.queued(), 0);
        }

        /// A request is in flight from when its reader takes it until it is answered, abandoned or
        /// dropped; each of those gives the place back exactly once.
        #[test]
        fn a_responder_gives_its_place_back_once_however_it_ends() {
            let state = ConnState::detached();
            let (tx, rx) = mpsc::sync_channel(WRITER_QUEUE);
            let mut responders = Vec::new();
            for id in 0..4 {
                assert!(state.acquire());
                responders.push(Responder::new(id, tx.clone(), Arc::clone(&state)));
            }
            assert_eq!(state.in_flight(), 4);
            let mut it = responders.into_iter();
            it.next().unwrap().answer(Ok(json!(0)));
            assert_eq!(state.in_flight(), 3);
            it.next().unwrap().abandon();
            assert_eq!(state.in_flight(), 2);
            // Dropped unanswered: the client is told `internal`, and the place is given back.
            drop(it.next().unwrap());
            assert_eq!(state.in_flight(), 1);
            let lines: Vec<String> = rx.try_iter().map(|q| q.line.clone()).collect();
            assert_eq!(lines.len(), 2);
            assert!(lines[1].contains("internal"), "{}", lines[1]);
            drop(it.next());
            assert_eq!(state.in_flight(), 0);
        }

        /// A reader waiting for room is woken by `close` (a failed write, a full writer queue): it asks again
        /// and is told the connection is closed. Nothing else wakes it here (no request ends), so without
        /// the wake it waits for ever.
        #[test]
        fn a_reader_waiting_for_room_wakes_when_the_connection_is_closed() {
            let state = ConnState::detached();
            for _ in 0..MAX_IN_FLIGHT {
                assert!(state.acquire());
            }
            let (told, hears) = mpsc::channel();
            let waiting = Arc::clone(&state);
            std::thread::spawn(move || {
                let _ = told.send(waiting.acquire());
            });
            // It is waiting: nothing comes while the connection is open.
            assert!(hears.recv_timeout(Duration::from_millis(200)).is_err());
            assert!(state.close());
            assert_eq!(hears.recv_timeout(Duration::from_secs(5)), Ok(false));
            // And one that waits and then gets room (an answer) is told yes.
            let state = ConnState::detached();
            for _ in 0..MAX_IN_FLIGHT {
                assert!(state.acquire());
            }
            let (told, hears) = mpsc::channel();
            let waiting = Arc::clone(&state);
            std::thread::spawn(move || {
                let _ = told.send(waiting.acquire());
            });
            assert!(hears.recv_timeout(Duration::from_millis(200)).is_err());
            state.release();
            assert_eq!(hears.recv_timeout(Duration::from_secs(5)), Ok(true));
        }

        /// The main thread never waits for a client: an answer for a connection whose writer queue is full
        /// closes the connection (and drops the answer) at once; a reader that asks for room after that
        /// is told the connection is closed.
        #[test]
        fn a_full_writer_queue_closes_the_connection_and_never_blocks() {
            let state = ConnState::detached();
            let (tx, rx) = mpsc::sync_channel(2);
            let responders: Vec<Responder> = (0..5_u64)
                .map(|id| {
                    assert!(state.acquire());
                    Responder::new(id, tx.clone(), Arc::clone(&state))
                })
                .collect();
            // The answers are given on a thread, so a send that waits for room makes this test fail (after
            // five seconds) instead of hanging it.
            let (done, finished) = mpsc::channel();
            std::thread::spawn(move || {
                for (id, responder) in responders.into_iter().enumerate() {
                    responder.answer(Ok(json!(id)));
                }
                let _ = done.send(());
            });
            assert!(
                finished.recv_timeout(Duration::from_secs(5)).is_ok(),
                "an answer waited for a full writer queue"
            );
            // Two lines fit; the third found the queue full and closed the connection.
            assert_eq!(rx.try_iter().count(), 2);
            assert!(!state.acquire());
            assert!(!state.close(), "already closed");
            // A queue whose receiver is gone (the client closed) is not an error to close over.
            let state = ConnState::detached();
            let (tx, rx) = mpsc::sync_channel(2);
            drop(rx);
            assert!(state.acquire());
            Responder::new(1, tx, Arc::clone(&state)).answer(Ok(json!(1)));
            assert!(state.acquire());
        }

        /// A client that writes `later` requests `from` to `to` (each waits for an answer) without reading:
        /// its socket, to read answers on, and the thread that writes. The thread ends when everything is
        /// written or the socket is closed; it can wait for ever while the server does not read (that is
        /// the backpressure), so a test closes the socket before it joins.
        fn send_laters(path: &Path, from: u64, to: u64) -> (Stream, std::thread::JoinHandle<()>) {
            let stream = connect(path).unwrap();
            let mut writer = stream.try_clone().unwrap();
            // A write that waits for ever would hang a test that went wrong.
            writer
                .set_write_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let sender = std::thread::spawn(move || {
                for id in from..=to {
                    let line = format!("{{\"id\":{id},\"cmd\":\"later\",\"params\":{{}}}}\n");
                    if writer.write_all(line.as_bytes()).is_err() {
                        break;
                    }
                }
            });
            (stream, sender)
        }

        /// The reader of a connection stops reading at `MAX_IN_FLIGHT` requests that are not answered
        /// (the client's writes then wait: backpressure), stays there, and goes on as answers are written.
        #[test]
        fn the_reader_stops_at_the_in_flight_cap_and_goes_on_when_answers_come() {
            let s = served(Os::peer);
            let (stream, sender) = send_laters(&s.path, 1, 100);
            let cap = MAX_IN_FLIGHT;
            s.until("the cap is reached", |s| s.parked() == cap);
            // It stays there: the other 36 lines are not read, whatever the wait.
            std::thread::sleep(Duration::from_millis(300));
            assert_eq!(s.parked(), cap);
            assert_eq!(s.forwarded.load(Ordering::SeqCst), cap);
            // Ten answers are written (the client reads them): ten more requests are read.
            stream
                .set_read_timeout(Some(Duration::from_secs(10)))
                .unwrap();
            let mut client = BufReader::new(stream.try_clone().unwrap());
            for id in 1..=10_u64 {
                s.inbox
                    .send(Heard::Deliver(ReplyId(id), Ok(json!(id))))
                    .unwrap();
                let mut text = String::new();
                client.read_line(&mut text).unwrap();
                let got: Value = serde_json::from_str(&text).unwrap();
                assert_eq!(got, json!({ "id": id, "ok": id }));
            }
            s.until("the reader went on", |s| {
                s.forwarded.load(Ordering::SeqCst) == cap + 10
            });
            std::thread::sleep(Duration::from_millis(200));
            assert_eq!(s.forwarded.load(Ordering::SeqCst), cap + 10);
            assert_eq!(s.parked(), cap);
            // Closed for real (shut down: the writer thread holds a copy of the socket), so it can end.
            Os::end(&stream);
            sender.join().unwrap();
        }

        /// A reader that waits at the cap ends when its client has gone: the next answer that is written
        /// finds the connection dead (or just frees a place and lets the reader see the end), the router
        /// is told, and the connection's place is given back.
        #[test]
        fn a_reader_waiting_at_the_cap_ends_when_its_client_closes() {
            let s = served(Os::peer);
            let (stream, sender) = send_laters(&s.path, 1, 100);
            s.until("the cap is reached", |s| s.parked() == MAX_IN_FLIGHT);
            // The client goes: its lines are all written (they fit in the socket's buffers), so the writer
            // thread has ended, and dropping the socket closes it for real.
            sender.join().unwrap();
            drop(stream);
            std::thread::sleep(Duration::from_millis(100));
            assert_eq!(
                s.live(),
                1,
                "the connection stays until something wakes its reader"
            );
            // An answer for the connection: written to nobody, it closes the connection and wakes the
            // reader, which ends; the router drops what the connection had parked.
            s.inbox
                .send(Heard::Deliver(ReplyId(1), Ok(json!(1))))
                .unwrap();
            s.until("the connection ended", |s| s.live() == 0);
            s.until("the router was told", |s| s.parked() == 0);
            // Their commands still count (orphans) until their answers land: the 63 that were left, and
            // one more if the reader read a line before it saw the connection closed.
            assert!(
                (MAX_IN_FLIGHT - 1..=MAX_IN_FLIGHT).contains(&s.outstanding()),
                "{}",
                s.outstanding()
            );
        }

        /// A client that sends requests and never reads (the reviewer's flood: 50,000 requests of about
        /// 2 KB, 100 MB) cannot make the browser hold them or their answers: what it has in flight is at
        /// most `MAX_IN_FLIGHT`, the answers waiting to be written at most `WRITER_QUEUE` lines, and when
        /// that queue is full the connection is closed (the main thread never waits for a client). So the
        /// main thread runs a few hundred of them, not 50,000, and everyone else is answered meanwhile.
        #[test]
        fn a_client_that_never_reads_is_closed_and_the_queues_stay_bounded() {
            let s = served(Os::peer);
            let mut other = Client::connect(&s.path);
            other.send(r#"{"id":1,"cmd":"echo","params":"first"}"#);
            assert_eq!(other.recv(), Some(json!({ "id": 1, "ok": "first" })));
            let seen = s.forwarded.load(Ordering::SeqCst);
            let stream = connect(&s.path).unwrap();
            let mut writer = stream.try_clone().unwrap();
            let flood = std::thread::spawn(move || {
                let padding = "x".repeat(2_000);
                for id in 0..50_000_u64 {
                    let line =
                        format!("{{\"id\":{id},\"cmd\":\"echo\",\"params\":\"{padding}\"}}\n");
                    if writer.write_all(line.as_bytes()).is_err() {
                        break;
                    }
                }
            });
            // Meanwhile another client is answered, whatever the flood does to the main thread.
            for id in 2..20_u64 {
                other.send(&format!(r#"{{"id":{id},"cmd":"echo","params":{id}}}"#));
                assert_eq!(other.recv(), Some(json!({ "id": id, "ok": id })));
            }
            s.until("the flood's connection is closed", |s| s.live() == 1);
            flood.join().unwrap();
            let ran = s.forwarded.load(Ordering::SeqCst) - seen - 18;
            // Bounded by what fits: the writer's queue, what is in flight, and the socket's own buffers.
            let bound = WRITER_QUEUE + MAX_IN_FLIGHT + 200;
            assert!(
                ran <= bound,
                "the main thread ran {ran} of the flood's requests; bound {bound}"
            );
            // (Not asserted: how much the client managed to write. After the server shuts a socket down its
            // peer's writes may be thrown away without an error until the last copy of it is closed, so a
            // client can "send" everything; what bounds the browser is what it ran.)
            drop(stream);
            drop(other);
            s.until("everything is given back", |s| s.live() == 0);
        }

        fn forward_nowhere() -> Forward {
            Arc::new(|_| false)
        }

        /// What only a socket that is a file has: its mode, its folder, its removal, and a client that
        /// closes one side.
        #[cfg(unix)]
        mod unix_only {
            use std::os::unix::fs::PermissionsExt as _;

            use super::*;

            #[test]
            fn the_socket_is_for_its_owner_only() {
                let s = served(Os::peer);
                let mode = std::fs::metadata(&s.path).unwrap().permissions().mode();
                assert_eq!(mode & 0o777, 0o600);
            }

            /// Task 16 note (Task 17): a socket that is bound but cannot be served (the accept thread did
            /// not start) leaves no file behind: a client finds nothing, not a socket nobody accepts on.
            #[test]
            fn a_socket_that_cannot_be_served_leaves_no_file() {
                let dir = tempfile::tempdir().unwrap();
                let path = dir.path().join("script.sock");
                let listener = Os::bind(&path).unwrap();
                assert!(std::fs::symlink_metadata(&path).is_ok(), "bound");
                let got = serve_bound(path.clone(), listener, |_| {
                    Err(io::Error::other("no accept thread"))
                });
                assert_eq!(got.unwrap_err().to_string(), "no accept thread");
                assert!(
                    std::fs::symlink_metadata(&path).is_err(),
                    "the socket file was left behind"
                );
            }

            /// A client that sends its commands and shuts down its writing side still gets the answers
            /// that were ready.
            #[test]
            fn half_closed_client_still_gets_ready_answers() {
                let s = served(Os::peer);
                let mut c = Client::connect(&s.path);
                c.send(r#"{"id":1,"cmd":"echo","params":"a"}"#);
                c.send(r#"{"id":2,"cmd":"echo","params":"b"}"#);
                c.stream.shutdown(std::net::Shutdown::Write).unwrap();
                assert_eq!(c.recv(), Some(json!({ "id": 1, "ok": "a" })));
                assert_eq!(c.recv(), Some(json!({ "id": 2, "ok": "b" })));
                assert_eq!(c.recv(), None);
                s.until("done", |s| s.live() == 0);
            }

            /// The per-user temporary folder of a test, as the system makes it: a fresh folder of ours,
            /// mode 0700.
            fn private_dir() -> tempfile::TempDir {
                let dir = tempfile::tempdir().unwrap();
                std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700))
                    .unwrap();
                dir
            }

            fn tmp_of(dir: &Path) -> impl Fn() -> Option<PathBuf> + '_ {
                move || Some(dir.to_path_buf())
            }

            #[test]
            fn socket_absent_on_real_world_without_setting() {
                let dir = tempfile::tempdir().unwrap();
                let tmp = private_dir();
                let none = open(
                    &World::Real,
                    false,
                    dir.path(),
                    &tmp_of(tmp.path()),
                    forward_nowhere(),
                )
                .unwrap();
                assert!(none.is_none());
                assert!(!dir.path().join("script.sock").exists());
                assert_eq!(std::fs::read_dir(tmp.path()).unwrap().count(), 0);
                // Switched on, the real world has one; so does a test world, always.
                for (world, on) in [(World::Real, true), (World::parse("t1").unwrap(), false)] {
                    let server = open(
                        &world,
                        on,
                        dir.path(),
                        &tmp_of(tmp.path()),
                        forward_nowhere(),
                    )
                    .unwrap()
                    .unwrap();
                    assert_eq!(server.path(), dir.path().join("script.sock"));
                    assert!(server.path().exists());
                    server.remove();
                    assert!(!server.path().exists());
                }
            }

            #[test]
            fn long_profile_path_falls_back_to_tmpdir() {
                let tmp = private_dir();
                let home = tempfile::tempdir().unwrap();
                let long = home.path().join("p".repeat(110));
                std::fs::create_dir_all(&long).unwrap();
                let t1 = World::parse("t1").unwrap();
                let server = open(&t1, false, &long, &tmp_of(tmp.path()), forward_nowhere())
                    .unwrap()
                    .unwrap();
                assert_eq!(server.path(), tmp.path().join("emblem-t1.sock"));
                let mode = std::fs::metadata(server.path())
                    .unwrap()
                    .permissions()
                    .mode();
                assert_eq!(mode & 0o777, 0o600);
                assert!(!long.join("script.sock").exists());
                connect(server.path()).unwrap();
                server.remove();
            }

            /// F1: a socket that has to go in the temporary folder goes only in a folder that is ours
            /// with mode 0700; otherwise nothing is bound, and the reason is the error.
            #[test]
            fn open_checks_the_fallback_folder() {
                let home = tempfile::tempdir().unwrap();
                let long = home.path().join("p".repeat(110));
                std::fs::create_dir_all(&long).unwrap();
                let t1 = World::parse("t1").unwrap();
                let try_open = |tmp: &dyn Fn() -> Option<PathBuf>| {
                    open(&t1, false, &long, tmp, forward_nowhere())
                };
                // Shared folders (every mode with a group or other bit) are refused, and no file is made.
                for mode in [0o755, 0o770, 0o777, 0o701] {
                    let tmp = tempfile::tempdir().unwrap();
                    std::fs::set_permissions(tmp.path(), std::fs::Permissions::from_mode(mode))
                        .unwrap();
                    let err = try_open(&tmp_of(tmp.path())).unwrap_err();
                    assert_eq!(err.kind(), io::ErrorKind::PermissionDenied, "{mode:o}");
                    assert!(err.to_string().contains("no socket"), "{err}");
                    assert_eq!(
                        std::fs::read_dir(tmp.path()).unwrap().count(),
                        0,
                        "{mode:o}"
                    );
                }
                // A link to a good folder is refused.
                let good = private_dir();
                let holder = tempfile::tempdir().unwrap();
                let link = holder.path().join("tmp");
                std::os::unix::fs::symlink(good.path(), &link).unwrap();
                let err = try_open(&tmp_of(&link)).unwrap_err();
                assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
                assert_eq!(std::fs::read_dir(good.path()).unwrap().count(), 0);
                // No temporary folder at all (`$TMPDIR` unset and the system names none): no socket.
                let err = try_open(&|| None).unwrap_err();
                assert!(
                    err.to_string().contains("no per-user temporary folder"),
                    "{err}"
                );
                // The profile folder holds the socket, so the temporary folder is never looked at.
                let short = tempfile::tempdir().unwrap();
                let boom = || -> Option<PathBuf> { panic!("the temporary folder was looked at") };
                let server = open(&t1, false, short.path(), &boom, forward_nowhere())
                    .unwrap()
                    .unwrap();
                server.remove();
                // A good one is used.
                let server = try_open(&tmp_of(good.path())).unwrap().unwrap();
                assert_eq!(server.path(), good.path().join("emblem-t1.sock"));
                server.remove();
            }

            /// The premise of the fallback: the folder the system names for the user is a real folder of
            /// ours with mode 0700 (it is written with a trailing slash, which `check_socket_dir` copes with).
            #[test]
            fn the_systems_per_user_folder_passes_the_fallback_check() {
                let dir = crate::platform::sys::user_temp_dir().unwrap();
                assert_eq!(
                    emblem_store::check_socket_dir(&dir, Os::us().unwrap()),
                    Ok(()),
                    "{}",
                    dir.display()
                );
            }
        }

        /// What only a pipe has: a name of its world's, taken away by `remove`, held against a second
        /// listener.
        #[cfg(windows)]
        mod windows_only {
            use super::*;

            fn open_for(world: &World, on: bool) -> io::Result<Option<Server>> {
                let boom = || -> Option<PathBuf> { panic!("no pipe is in a folder") };
                open(world, on, Path::new("unused"), &boom, forward_nowhere())
            }

            /// The label of a real pipe, and what the bar makes of it: this test process, unsigned.
            #[test]
            fn the_label_of_our_own_pipe_is_this_process() {
                let path = fresh_address(Path::new("unused"));
                let listener = Os::bind(&path).unwrap();
                let _client = connect(&path).unwrap();
                let server = Os::next(&listener).unwrap().unwrap();
                let label = Os::label(&server).unwrap();
                assert_eq!(label["pid"], json!(std::process::id()));
                let look = crate::agent_session::peer_look(Some(&label));
                assert!(look.process.ends_with(".exe"), "{}", look.process);
                assert_eq!(look.signing, "Unsigned binary");
                assert!(look.warning);
            }

            #[test]
            fn a_world_has_a_pipe_only_when_it_may_and_while_it_is_served() {
                // The real world with the switch off: nothing is made. (Never opened for real here:
                // the person's own Emblem may be running.)
                assert!(open_for(&World::Real, false).unwrap().is_none());
                let world = World::parse(&format!("pipe-{}", std::process::id())).unwrap();
                let server = open_for(&world, false).unwrap().unwrap();
                assert_eq!(
                    server.path(),
                    Path::new(&emblem_store::script_pipe_name(&world))
                );
                drop(connect(server.path()).unwrap());
                // A second Emblem of the same world does not take the pipe over.
                assert!(open_for(&world, false).is_err());
                server.remove();
                assert!(connect(server.path()).is_err());
            }
        }
    }

    /// The app's glue, without a window: `Hosted` (what `app::ScriptRun` is the browser's half of) over
    /// a real engine, a real `AppHost` and the router. A script command that waits (`page.text`) is
    /// parked, its answer lands in the host when the page answers, and the router answers the client
    /// from its inbox. Without the claim in `Hosted::execute` the answer goes to the ring and the client
    /// waits for ever.
    struct EngineRuns {
        engine: Engine,
        web: FakeWeb,
        host: crate::wiring::AppHost,
        _profile: tempfile::TempDir,
    }

    impl Runs for EngineRuns {
        fn knows(&self, cmd: &str) -> bool {
            self.engine.knows(cmd)
        }

        fn run(
            &mut self,
            cmd: &str,
            params: Value,
            grant: Option<AgentGrant>,
        ) -> Result<Outcome<Value>, EngineError> {
            let web: &mut dyn WebEngine = &mut self.web;
            let host: &mut dyn Host = &mut self.host;
            let call = grant.map_or(Call::script(), Call::script_for_agent);
            self.engine.execute(cmd, params, call, web, host)
        }

        fn host(&mut self) -> &mut crate::wiring::AppHost {
            &mut self.host
        }
    }

    #[test]
    fn the_apps_glue_claims_a_pending_script_command_and_its_answer_reaches_the_client() {
        use emblem_engine::{Effect, WebEvent};
        let profile = tempfile::tempdir().unwrap();
        let store = emblem_store::Store::open(profile.path()).unwrap();
        let mut host = crate::wiring::AppHost::new(
            crate::wiring::spawn_writer(store),
            None,
            std::collections::BTreeSet::new(),
        );
        let (sink, mut inbox) = futures::channel::mpsc::unbounded();
        host.deliver_claimed_replies(sink);
        let state = BrowserState {
            world_is_test: true,
            ..BrowserState::default()
        };
        let engine = Engine::new(
            Registry::build(cmds::all()).unwrap(),
            state,
            StdArc::new(FakeClock::new(1_000)),
        );
        let mut target = Hosted(EngineRuns {
            engine,
            web: FakeWeb::new(),
            host,
            _profile: profile,
        });
        let mut router = Router::default();
        // A bench tab, answered at once.
        let (req, rx) = request(1, "tab.new");
        let Request { conn, reply, .. } = req;
        router.handle(
            Request {
                conn,
                cmd: "tab.new".to_owned(),
                params: raw(json!({ "url": "https://page.example/" })),
                reply,
                peer: None,
            },
            &mut target,
        );
        let tab = line(&rx)["ok"]["id"].as_u64().unwrap();
        // Its text: pending, so parked, and claimed in the host.
        let (req, rx) = request(2, "page.text");
        let Request { conn, reply, .. } = req;
        router.handle(
            Request {
                conn,
                cmd: "page.text".to_owned(),
                params: raw(json!({ "id": tab })),
                reply,
                peer: None,
            },
            &mut target,
        );
        assert_eq!(router.parked(), 1);
        assert_eq!(target.0.host.replies.claimed(), 1);
        assert!(rx.try_recv().is_err());
        // The page answers: the engine resolves the reply into the host, which sends it to the inbox.
        let reply = target
            .0
            .web
            .applied
            .iter()
            .find_map(|e| match e {
                Effect::Eval { reply, .. } => Some(*reply),
                _ => None,
            })
            .unwrap();
        {
            let EngineRuns {
                engine, web, host, ..
            } = &mut target.0;
            engine
                .on_web_event(
                    WebEvent::EvalResult {
                        reply,
                        value: Ok("the page text".to_owned()),
                    },
                    web,
                    host,
                )
                .unwrap();
        }
        let (id, answer) = inbox
            .try_recv()
            .expect("the answer was not delivered to the router");
        router.deliver(id, answer);
        assert_eq!(line(&rx), json!({ "id": 2, "ok": "the page text" }));
        assert_eq!(router.parked(), 0);
        assert_eq!(target.0.host.replies.claimed(), 0);
        assert_eq!(target.0.host.replies.unclaimed(), 0);
    }

    /// ADR-010 decision 3 through the app's glue (MCP Phase 3c-i): on the real profile with Agent
    /// access on, a connection's `agent.requestSession` parks; when the person's approval reaches
    /// the engine (`AgentSessionDecided`, which 3c-ii's sheet sends) the answer goes to the client,
    /// the session is bound to that connection, and its later calls run with the grant: a read
    /// passes, an action is too much for `observe`. Another connection still has no session.
    #[test]
    fn an_approved_session_reaches_the_engine_with_every_call_of_its_connection() {
        use emblem_engine::{Effect, WebEvent};
        let profile = tempfile::tempdir().unwrap();
        let store = emblem_store::Store::open(profile.path()).unwrap();
        let mut host = crate::wiring::AppHost::new(
            crate::wiring::spawn_writer(store),
            None,
            std::collections::BTreeSet::new(),
        );
        let (sink, mut inbox) = futures::channel::mpsc::unbounded();
        host.deliver_claimed_replies(sink);
        let mut engine = Engine::new(
            Registry::build(cmds::all()).unwrap(),
            BrowserState::default(), // the real profile
            StdArc::new(FakeClock::new(1_000)),
        );
        let mut web = FakeWeb::new();
        engine
            .execute(
                "settings.set",
                json!({ "key": "agent_access", "value": true }),
                Call::ui(),
                &mut web,
                &mut host,
            )
            .unwrap();
        let mut target = Hosted(EngineRuns {
            engine,
            web,
            host,
            _profile: profile,
        });
        let mut router = Router::default();
        let (a, b) = (ConnId(1), ConnId(2));
        let peer = json!({ "pid": 42, "path": "/bin/agent", "signing": "unsigned" });
        let (req, rx) = request_from(
            a,
            1,
            REQUEST_SESSION,
            json!({ "client": "agent", "mode": "act", "peer": "forged" }),
            Some(peer.clone()),
        );
        router.handle(req, &mut target);
        assert_eq!(router.parked(), 1);
        let (reply, seen) = target
            .0
            .web
            .applied
            .iter()
            .find_map(|e| match e {
                Effect::AskAgentSession { reply, peer, .. } => Some((*reply, peer.clone())),
                _ => None,
            })
            .unwrap();
        assert_eq!(seen, Some(peer), "the router's peer, not the client's");
        // The person approves, in a weaker mode than asked.
        {
            let EngineRuns {
                engine, web, host, ..
            } = &mut target.0;
            engine
                .on_web_event(
                    WebEvent::AgentSessionDecided {
                        reply,
                        approved: Some(AgentMode::Observe),
                        once: false,
                        full: false,
                        spaces: Vec::new(),
                    },
                    web,
                    host,
                )
                .unwrap();
        }
        let (id, answer) = inbox.try_recv().expect("the answer was not delivered");
        router.deliver(id, answer);
        let answer = line(&rx);
        assert_eq!(answer["ok"]["mode"], "observe");
        let session = answer["ok"]["session"].as_u64().unwrap();
        assert!(session > 0);
        assert_eq!(
            router.session_of(a),
            Some(AgentGrant::approved(session, AgentMode::Observe))
        );
        // A read passes the gate; an action needs `act`.
        let (req, rx) = request_from(a, 2, "window.probe", json!({}), None);
        router.handle(req, &mut target);
        assert!(line(&rx)["ok"].is_object());
        let (req, rx) = request_from(a, 3, "tab.new", json!({}), None);
        router.handle(req, &mut target);
        let refused = line(&rx);
        assert!(
            refused["err"]["message"]
                .as_str()
                .unwrap()
                .contains("needs an agent session in act mode"),
            "{refused}"
        );
        // Another connection has no session.
        let (req, rx) = request_from(b, 4, "window.probe", json!({}), None);
        router.handle(req, &mut target);
        assert_eq!(line(&rx)["err"]["message"], cmds::AGENT_NEEDS_SESSION);
        // Stop: the connection's calls carry nothing again.
        router.revoke(session, SessionEnd::Stop);
        let (req, rx) = request_from(a, 5, "window.probe", json!({}), None);
        router.handle(req, &mut target);
        assert_eq!(line(&rx)["err"]["message"], cmds::AGENT_NEEDS_SESSION);
    }

    /// ADR-010 decision 4 through the app's glue (MCP 3d-i): an approved act session's `agent.act`
    /// is refused until the person grants the page's origin; `agent.requestOrigin` parks until
    /// the decision (`AgentOriginDecided`, which only the prompt's click sends) reaches the engine;
    /// then the act goes through. When the session ends (the router's `Ended` news, which the app
    /// hands to `Engine::end_agent_session`), its grant is gone and its waiting ask is answered.
    #[test]
    fn an_origin_grant_opens_acting_until_the_session_ends() {
        use emblem_engine::{Effect, WebEvent};
        let profile = tempfile::tempdir().unwrap();
        let store = emblem_store::Store::open(profile.path()).unwrap();
        let mut host = crate::wiring::AppHost::new(
            crate::wiring::spawn_writer(store),
            None,
            std::collections::BTreeSet::new(),
        );
        let (sink, mut inbox) = futures::channel::mpsc::unbounded();
        host.deliver_claimed_replies(sink);
        let mut engine = Engine::new(
            Registry::build(cmds::all()).unwrap(),
            BrowserState::default(), // the real profile
            StdArc::new(FakeClock::new(1_000)),
        );
        let mut web = FakeWeb::with_caps(emblem_engine::Capabilities {
            agent_js_input: true,
            isolated_world: true,
            ..Default::default()
        });
        engine
            .execute(
                "settings.set",
                json!({ "key": "agent_access", "value": true }),
                Call::ui(),
                &mut web,
                &mut host,
            )
            .unwrap();
        let mut open = |url: &str| -> u64 {
            let out = engine
                .execute(
                    "tab.new",
                    json!({ "url": url }),
                    Call::ui(),
                    &mut web,
                    &mut host,
                )
                .unwrap();
            let Outcome::Ready(v) = out else {
                panic!("tab.new: {out:?}")
            };
            v["id"].as_u64().unwrap()
        };
        let (a, b) = (open("https://a.example/"), open("https://b.example/"));
        let mut target = Hosted(EngineRuns {
            engine,
            web,
            host,
            _profile: profile,
        });
        let mut router = Router::default();
        let conn = ConnId(1);
        let (req, rx) = request_from(
            conn,
            1,
            REQUEST_SESSION,
            json!({ "client": "agent", "mode": "act" }),
            None,
        );
        router.handle(req, &mut target);
        let reply = target
            .0
            .web
            .applied
            .iter()
            .find_map(|e| match e {
                Effect::AskAgentSession { reply, .. } => Some(*reply),
                _ => None,
            })
            .unwrap();
        let decide = |target: &mut Hosted<EngineRuns>, e: WebEvent| {
            let EngineRuns {
                engine, web, host, ..
            } = &mut target.0;
            engine.on_web_event(e, web, host).unwrap();
        };
        decide(
            &mut target,
            WebEvent::AgentSessionDecided {
                reply,
                approved: Some(AgentMode::Act),
                once: false,
                // Tab `a` is in Personal: the person turned it on (MCP 3d-ii).
                full: false,
                spaces: vec![emblem_primitives::SpaceId::FIRST],
            },
        );
        let (id, answer) = inbox.try_recv().unwrap();
        router.deliver(id, answer);
        let session = line(&rx)["ok"]["session"].as_u64().unwrap();
        let _ = router.take_news();

        let act = |n: u64, tab: u64| {
            request_from(
                conn,
                n,
                "agent.act",
                json!({ "id": tab, "ref_id": "e1", "action": "click" }),
                None,
            )
        };
        let (req, rx) = act(2, a);
        router.handle(req, &mut target);
        assert_eq!(
            line(&rx)["err"]["message"],
            "`agent.act` on https://a.example needs an act grant: call agent.requestOrigin"
        );
        // The ask parks; the person allows it.
        let (req, rx) = request_from(
            conn,
            3,
            "agent.requestOrigin",
            json!({ "id": a, "level": "act" }),
            None,
        );
        router.handle(req, &mut target);
        assert_eq!(router.parked(), 1);
        let asked = |target: &Hosted<EngineRuns>| -> Vec<ReplyId> {
            target
                .0
                .web
                .applied
                .iter()
                .filter_map(|e| match e {
                    Effect::AskAgentOrigin { reply, .. } => Some(*reply),
                    _ => None,
                })
                .collect()
        };
        let origin_reply = asked(&target)[0];
        decide(
            &mut target,
            WebEvent::AgentOriginDecided {
                reply: origin_reply,
                allowed: true,
            },
        );
        let (id, answer) = inbox.try_recv().unwrap();
        router.deliver(id, answer);
        assert_eq!(
            line(&rx)["ok"],
            json!({ "origin": "https://a.example", "level": "act", "granted": true })
        );
        // Now the act goes to the page (it waits for the page's answer).
        let (req, _rx) = act(4, a);
        router.handle(req, &mut target);
        assert_eq!(router.parked(), 1);
        // An ask for B waits; the session ends (Stop).
        let (req, _rx) = request_from(
            conn,
            5,
            "agent.requestOrigin",
            json!({ "id": b, "level": "act" }),
            None,
        );
        router.handle(req, &mut target);
        let b_reply = asked(&target)[1];
        router.stop(session, SessionEnd::Stop);
        // The app hands every `Ended` to the engine (`Browser::agent_news`).
        for news in router.take_news() {
            if let AgentNews::Ended { session, why } = news {
                let EngineRuns {
                    engine, web, host, ..
                } = &mut target.0;
                engine.end_agent_session(session, why, web, host);
            }
        }
        assert!(target.0.engine.agent_origins_of(session).is_none());
        let mut ended = Vec::new();
        while let Ok((id, answer)) = inbox.try_recv() {
            ended.push((id, answer));
        }
        let b_answer = ended.iter().find(|(id, _)| *id == b_reply).unwrap();
        assert_eq!(
            b_answer.1.clone().unwrap_err().message,
            cmds::AGENT_ORIGIN_SESSION_ENDED
        );
    }

    /// ADR-010 decision 3 through the app's glue, in a test world (where the hand test runs): two
    /// sessions the person approved through the sheet, one with a request waiting on its origin
    /// ask, and a third agent's ask still in the sheet. Agent access set off while it stays off
    /// changes nothing; on and then off ends it all as Stop would: the window's board is empty, the
    /// router answers the waiting request `AGENT_ACCESS_OFF` and closes both connections, the
    /// sheet's ask is answered `AGENT_ACCESS_OFF` (denied: no session), and the log has one `ended`
    /// record per session, `agent-access-off`.
    #[test]
    fn agent_access_turned_off_ends_every_session_through_the_apps_glue() {
        use crate::agent_session::AgentBoard;
        use crate::wiring::{AgentAsk, OriginAsk, agent_access_now};
        use emblem_domain::agent_activity::{ActivityKind, ActivityRecord};
        use emblem_engine::{Effect, WebEvent};
        let profile = tempfile::tempdir().unwrap();
        let store = emblem_store::Store::open(profile.path()).unwrap();
        let mut host = crate::wiring::AppHost::new(
            crate::wiring::spawn_writer(store),
            None,
            std::collections::BTreeSet::new(),
        )
        .with_world_dir(profile.path().to_path_buf());
        let (sink, mut inbox) = futures::channel::mpsc::unbounded();
        host.deliver_claimed_replies(sink);
        let mut engine = Engine::new(
            Registry::build(cmds::all()).unwrap(),
            BrowserState {
                world_is_test: true,
                ..BrowserState::default()
            },
            StdArc::new(FakeClock::new(1_000)),
        );
        let mut web = FakeWeb::with_caps(emblem_engine::Capabilities {
            agent_js_input: true,
            isolated_world: true,
            ..Default::default()
        });
        let out = engine
            .execute(
                "tab.new",
                json!({ "url": "https://a.example/" }),
                Call::ui(),
                &mut web,
                &mut host,
            )
            .unwrap();
        let Outcome::Ready(v) = out else {
            panic!("tab.new: {out:?}")
        };
        let tab = v["id"].as_u64().unwrap();
        let folder = host.profile_dir().unwrap();
        let mut target = Hosted(EngineRuns {
            engine,
            web,
            host,
            _profile: profile,
        });
        let mut router = Router::default();
        let mut board = AgentBoard::default();
        let now = Instant::now();
        let asked = |target: &Hosted<EngineRuns>| -> Option<ReplyId> {
            target.0.web.applied.iter().rev().find_map(|e| match e {
                Effect::AskAgentSession { reply, .. } => Some(*reply),
                _ => None,
            })
        };
        let start = json!({ "client": "agent", "mode": "act", "approval": true });
        // Two sessions, approved in the sheet, each bound to its connection.
        let (a, b, c) = (ConnId(1), ConnId(2), ConnId(3));
        let (sa, sb, sc) = (
            ConnState::detached(),
            ConnState::detached(),
            ConnState::detached(),
        );
        let mut sessions = Vec::new();
        for (conn, state) in [(a, &sa), (b, &sb)] {
            let (req, rx) = request_with(conn, state, 1, REQUEST_SESSION, start.clone());
            router.handle(req, &mut target);
            let reply = asked(&target).unwrap();
            let EngineRuns {
                engine, web, host, ..
            } = &mut target.0;
            engine
                .on_web_event(
                    WebEvent::AgentSessionDecided {
                        reply,
                        approved: Some(AgentMode::Act),
                        once: false,
                        full: false,
                        spaces: vec![emblem_primitives::SpaceId::FIRST],
                    },
                    web,
                    host,
                )
                .unwrap();
            let (id, answer) = inbox.try_recv().unwrap();
            router.deliver(id, answer);
            sessions.push(line(&rx)["ok"]["session"].as_u64().unwrap());
        }
        for news in router.take_news() {
            if let AgentNews::Began {
                session,
                reply,
                client,
                mode,
                once,
                ..
            } = news
            {
                board.began(session, reply, client, mode, once, now);
            }
        }
        // Session A's origin ask waits (its request parked), and so does a third agent's ask.
        let (req, waiting) = request_with(
            a,
            &sa,
            2,
            "agent.requestOrigin",
            json!({ "id": tab, "level": "act" }),
        );
        router.handle(req, &mut target);
        let origin_reply = target
            .0
            .web
            .applied
            .iter()
            .find_map(|e| match e {
                Effect::AskAgentOrigin { reply, .. } => Some(*reply),
                _ => None,
            })
            .unwrap();
        board.ask_origin(OriginAsk {
            reply: origin_reply,
            session: sessions[0],
            tab: TabId(tab),
            origin: "https://a.example".to_owned(),
            level: emblem_engine::agent_access::OriginLevel::Act,
            title: String::new(),
        });
        let (req, sheet) = request_with(c, &sc, 3, REQUEST_SESSION, start.clone());
        router.handle(req, &mut target);
        let sheet_reply = asked(&target).unwrap();
        board.ask(AgentAsk {
            reply: sheet_reply,
            client: "agent".to_owned(),
            version: String::new(),
            mode: AgentMode::Act,
            peer: None,
        });
        assert_eq!(router.parked(), 2);
        // The app's look after every call: what `Browser::settle` does, and on to its router.
        let look = |target: &mut Hosted<EngineRuns>,
                    board: &mut AgentBoard,
                    router: &mut Router,
                    inbox: &mut futures::channel::mpsc::UnboundedReceiver<(
            ReplyId,
            Result<Value, EngineError>,
        )>|
         -> bool {
            let EngineRuns { engine, host, .. } = &mut target.0;
            let Some(_ended) = agent_access_now(board, engine, host) else {
                return false;
            };
            router.stop_all(SessionEnd::AccessOff);
            // `Browser::agent_news`: every `Ended` to the engine.
            for news in router.take_news() {
                if let AgentNews::Ended { session, why } = news {
                    assert!(!board.ended(session), "the board still held {session}");
                    let EngineRuns {
                        engine, web, host, ..
                    } = &mut target.0;
                    engine.end_agent_session(session, why, web, host);
                }
            }
            // The answers the engine gave (the sheet's ask, the origin ask) go to the router.
            while let Ok((id, answer)) = inbox.try_recv() {
                router.deliver(id, answer);
            }
            true
        };
        // Off, and set off again: nothing ends (a test world's sheet sessions are not tied to it).
        let set = |target: &mut Hosted<EngineRuns>, router: &mut Router, n: u64, on: bool| {
            let (req, rx) = request_from(
                ConnId(9),
                n,
                "settings.setForTest",
                json!({ "key": "agent_access", "value": on }),
                None,
            );
            router.handle(req, target);
            let got = line(&rx);
            assert!(got.get("ok").is_some(), "set {on}: {got}");
        };
        assert!(!look(&mut target, &mut board, &mut router, &mut inbox));
        set(&mut target, &mut router, 10, false);
        assert!(!look(&mut target, &mut board, &mut router, &mut inbox));
        assert_eq!(board.live().count(), 2);
        set(&mut target, &mut router, 11, true);
        assert!(!look(&mut target, &mut board, &mut router, &mut inbox));
        assert_eq!(board.live().count(), 2);
        // On to off: every session ends as Stop would.
        set(&mut target, &mut router, 12, false);
        assert!(look(&mut target, &mut board, &mut router, &mut inbox));
        assert_eq!(board.live().count(), 0, "no indicator, no banner");
        assert!(board.front().is_none(), "no sheet, no prompt");
        // A's waiting request is its last line, which closes it (`closes_after`);
        // B had nothing waiting and is closed at once.
        let queued = waiting.recv_timeout(Duration::from_secs(5)).unwrap();
        let got: Value = serde_json::from_str(&queued.line).unwrap();
        assert_eq!(got["err"]["message"], AGENT_ACCESS_OFF, "{got}");
        assert!(closes_after(&queued));
        assert!(sb.is_closed());
        assert!(
            !sc.is_closed(),
            "the asking agent's connection had no session"
        );
        let got = line(&sheet);
        assert_eq!(got["err"]["message"], AGENT_ACCESS_OFF, "{got}");
        assert_eq!(router.session_of(c), None, "denied: no session");
        assert_eq!(router.parked(), 0);
        // The log: one `ended` per session, `agent-access-off`; nothing after.
        let _flushed = target.0.host.agent_activity();
        let ended: Vec<(u64, Option<String>)> = emblem_store::activity::read_newest(&folder, 1_000)
            .iter()
            .filter_map(|l| ActivityRecord::from_line(l))
            .filter(|r| r.event == ActivityKind::Ended)
            .map(|r| (r.session, r.outcome))
            .collect();
        let off = Some("agent-access-off".to_owned());
        assert_eq!(
            ended,
            [(sessions[0], off.clone()), (sessions[1], off)],
            "one each"
        );
    }

    // ---- bench tabs, at the engine ----------------------------------------------------------

    /// The router over a real engine with the fakes of `emblem-testkit`.
    struct EngineTarget {
        engine: Engine,
        web: FakeWeb,
        host: FakeHost,
    }

    impl Target for EngineTarget {
        fn knows(&self, cmd: &str) -> bool {
            self.engine.knows(cmd)
        }

        fn execute(
            &mut self,
            cmd: &str,
            params: Value,
            grant: Option<AgentGrant>,
        ) -> Result<Outcome<Value>, EngineError> {
            let web: &mut dyn WebEngine = &mut self.web;
            let host: &mut dyn Host = &mut self.host;
            let call = grant.map_or(Call::script(), Call::script_for_agent);
            self.engine.execute(cmd, params, call, web, host)
        }
    }

    /// The router's lookup is the engine's registry: a command of any surface is known (the engine
    /// answers `surface-denied` for one a script may not call, not `not-found`), one that is not
    /// registered is not.
    #[test]
    fn the_router_knows_the_commands_the_engine_registers_and_only_those() {
        let engine = Engine::new(
            Registry::build(cmds::all()).unwrap(),
            BrowserState::default(),
            StdArc::new(FakeClock::new(1_000)),
        );
        let t = EngineTarget {
            engine,
            web: FakeWeb::new(),
            host: FakeHost::new(),
        };
        for known in ["window.probe", "tab.new", "settings.set", "tab.webEvent"] {
            assert!(t.knows(known), "{known}");
        }
        for unknown in ["x", "", "tab.nope", "window.probe ", "TAB.NEW"] {
            assert!(!t.knows(unknown), "{unknown:?}");
        }
    }

    #[test]
    fn bench_tabs_not_in_session() {
        let state = BrowserState {
            world_is_test: true,
            ..BrowserState::default()
        };
        let engine = Engine::new(
            Registry::build(cmds::all()).unwrap(),
            state,
            StdArc::new(FakeClock::new(1_000)),
        );
        let mut t = EngineTarget {
            engine,
            web: FakeWeb::new(),
            host: FakeHost::new(),
        };
        // A tab of the person's, from the window.
        let mine = t
            .engine
            .execute(
                "tab.new",
                json!({ "url": "https://mine.example/" }),
                Call::ui(),
                &mut t.web,
                &mut t.host,
            )
            .unwrap();
        assert!(matches!(mine, Outcome::Ready(_)));
        // A tab of the script's, through the socket's router.
        let mut router = Router::default();
        let (tx, rx) = mpsc::sync_channel(WRITER_QUEUE);
        router.handle(
            Request {
                conn: CONN,
                cmd: "tab.new".to_owned(),
                params: raw(json!({ "url": "https://bench.example/" })),
                reply: Responder::new(1, tx, ConnState::detached()),
                peer: None,
            },
            &mut t,
        );
        let answer = line(&rx);
        let bench = TabId(answer["ok"]["id"].as_u64().unwrap());
        let tab = t
            .engine
            .snapshot()
            .strip
            .tabs
            .iter()
            .find(|tab| tab.id == bench)
            .unwrap();
        assert_eq!(tab.origin, TabOrigin::Bench);
        let doc = SessionDoc::capture(&t.engine.snapshot().strip);
        let urls: Vec<String> = doc
            .tabs
            .iter()
            .map(|tab| format!("{:?}", tab.url))
            .collect();
        assert_eq!(doc.tabs.len(), 1, "{urls:?}");
        assert!(urls[0].contains("mine.example"), "{urls:?}");
        // It never took the selection either.
        assert_ne!(t.engine.snapshot().strip.selected, Some(bench));
    }
}
