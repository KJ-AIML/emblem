//! The script socket (ADR-001 F13, R9): how tests, benches and agents drive a running Emblem.
//!
//! **Where and when.** The socket is `<profile>/script.sock`, or `$TMPDIR/emblem-<world>.sock`
//! when that path is too long for `sun_path` (`emblem_store::script_socket_path`, the rule
//! `emblem-bench` shares). It is opened only in a test world, or on the real world when the person
//! switched `settings.script_socket` on (`allowed`); otherwise it is never created. A stale file
//! is removed before binding, the socket is `chmod 0600` after it, and every connection whose
//! peer is another user (`getpeereid`) is closed before a byte is read.
//!
//! **Protocol.** Newline-delimited JSON, one request per line and one response line per request:
//! - request `{"id": <u64>, "cmd": "<command id>", "params": {…}}`;
//! - response `{"id": …, "ok": <value>}` or `{"id": …, "err": {"code": "<ErrorCode>", "message":
//!   "…"}}`, with the code of `ErrorCode::as_str`;
//! - a line that is not JSON, or lacks one of the three fields, is answered `bad-params` with
//!   `"id": null`, and the connection stays open;
//! - a line longer than `MAX_LINE` bytes closes the connection.
//!
//! Responses to one connection come in the order the answers are ready, not the order of the
//! requests: a `tab.wait` answers after a `window.probe` sent after it. Match them by `id`.
//!
//! **Threads.** Nothing polls; an idle socket costs no CPU.
//! - The accept thread blocks in `accept`. It checks the peer's uid and starts two threads per
//!   connection.
//! - The reader blocks in `read`, parses each line and hands the request to the GPUI main thread
//!   through `forward` (a `futures` channel in the app). Malformed lines are answered from here.
//! - The writer blocks on a `std::sync::mpsc` receiver and writes each response line. It ends
//!   when every `Responder` of the connection is gone.
//! - On the main thread, a task (`app::Browser::serve_script`) runs each request with
//!   `Engine::execute(cmd, params, Call::script(), …)` through a `Router`: a `Ready` answer goes
//!   back at once, a `Pending(id)` is parked until the `Host` holds the reply for `id`. The reply
//!   can already be there when `execute` returns (a page that answers at once), so the router
//!   looks right after `execute`, and again each time the host says a reply landed.
//!
//! R4 is the engine's: on a real world it hides private tabs from `Call::script()`. Nothing here
//! bypasses it.

use std::collections::HashMap;
use std::io::{self, BufRead as _, BufReader, Read as _, Write as _};
use std::net::Shutdown;
use std::os::unix::fs::PermissionsExt as _;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};
use std::time::Duration;

use emblem_engine::{EngineError, Outcome};
use emblem_primitives::{ErrorCode, ReplyId, World};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::wiring::log;

/// The longest request line, in bytes (the newline not counted). A longer one closes the
/// connection.
pub const MAX_LINE: usize = 1 << 20;

/// The socket's file mode: the owner only.
pub const SOCKET_MODE: u32 = 0o600;

/// How long the accept thread waits after `accept` fails (out of file descriptors, say) before it
/// tries again. Only on an error: an idle socket never wakes.
const ACCEPT_BACKOFF: Duration = Duration::from_millis(250);

/// R9: may this world open the socket? A test world always; the real world only when the person
/// switched `settings.script_socket` on.
pub fn allowed(world: &World, script_socket: bool) -> bool {
    world.is_test() || script_socket
}

// ---- the protocol -----------------------------------------------------------------------------

/// One request line, as read.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Wire {
    pub id: u64,
    pub cmd: String,
    pub params: Value,
}

/// Reads one request line. `Err` is the message of the `bad-params` answer.
pub fn parse_line(line: &[u8]) -> Result<Wire, String> {
    let bad = |e: serde_json::Error| format!("not a request: {e}");
    let v: Value = serde_json::from_slice(line).map_err(bad)?;
    // An object only: serde would also read a struct from an array.
    if !v.is_object() {
        return Err("not a request: a request is a JSON object {id, cmd, params}".to_owned());
    }
    serde_json::from_value::<Wire>(v).map_err(bad)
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

/// Where the answer of one request goes: the writer of its connection. A request is answered
/// once; one that is dropped unanswered (the browser went away with it parked) is answered
/// `internal`, so the client does not wait for ever.
pub struct Responder {
    id: u64,
    to: mpsc::Sender<String>,
    answered: bool,
}

impl Responder {
    pub fn new(id: u64, to: mpsc::Sender<String>) -> Responder {
        Responder {
            id,
            to,
            answered: false,
        }
    }

    /// Sends the answer. A connection that has closed meanwhile drops it.
    pub fn answer(mut self, result: Result<Value, EngineError>) {
        self.send(&result);
    }

    fn send(&mut self, result: &Result<Value, EngineError>) {
        self.answered = true;
        // Err only once the writer is gone (the client closed): nobody to tell.
        let _gone = self.to.send(response_line(Some(self.id), result));
    }
}

impl Drop for Responder {
    fn drop(&mut self) {
        if !self.answered {
            self.send(&Err(EngineError::new(
                ErrorCode::Internal,
                "the browser dropped the request without an answer",
            )));
        }
    }
}

/// A request on its way to the main thread.
pub struct Request {
    pub cmd: String,
    pub params: Value,
    pub reply: Responder,
}

// ---- the main thread's side -------------------------------------------------------------------

/// What the router runs requests on: the browser in the app, a fake in tests.
pub trait Target {
    /// `Engine::execute(cmd, params, Call::script(), …)`.
    fn execute(&mut self, cmd: &str, params: Value) -> Result<Outcome<Value>, EngineError>;
    /// The reply the host holds for `id`, taken out.
    fn take_reply(&mut self, id: ReplyId) -> Option<Result<Value, EngineError>>;
}

/// The requests waiting for a `Pending` reply, by reply id.
#[derive(Default)]
pub struct Router {
    parked: HashMap<ReplyId, Responder>,
}

impl Router {
    /// Runs `req` on `target`: a ready answer (or an error) goes back at once, a pending one is
    /// parked. Then every parked request whose reply is there is answered, the new one included
    /// (its reply may have reached the host before `execute` returned).
    pub fn handle(&mut self, req: Request, target: &mut dyn Target) {
        let Request { cmd, params, reply } = req;
        match target.execute(&cmd, params) {
            Ok(Outcome::Ready(v)) => reply.answer(Ok(v)),
            Ok(Outcome::Pending(id)) => {
                self.parked.insert(id, reply);
            }
            Err(e) => reply.answer(Err(e)),
        }
        self.drain(target);
    }

    /// Answers every parked request whose reply the host now holds.
    pub fn drain(&mut self, target: &mut dyn Target) {
        if self.parked.is_empty() {
            return;
        }
        let ready: Vec<(ReplyId, Result<Value, EngineError>)> = self
            .parked
            .keys()
            .filter_map(|id| target.take_reply(*id).map(|r| (*id, r)))
            .collect();
        for (id, result) in ready {
            if let Some(reply) = self.parked.remove(&id) {
                reply.answer(result);
            }
        }
    }

    /// How many requests wait for a reply.
    #[cfg(test)]
    pub fn parked(&self) -> usize {
        self.parked.len()
    }
}

// ---- the socket -------------------------------------------------------------------------------

/// How the server learns who is on the other end: the peer's uid. `getpeereid` in the app.
pub type PeerUid = fn(&UnixStream) -> io::Result<u32>;

/// Where the reader hands requests: `false` once the main thread is gone.
pub type Forward = Arc<dyn Fn(Request) -> bool + Send + Sync>;

/// The peer's effective uid (`getpeereid`).
pub fn peer_uid(stream: &UnixStream) -> io::Result<u32> {
    nix::unistd::getpeereid(stream)
        .map(|(uid, _gid)| uid.as_raw())
        .map_err(io::Error::from)
}

/// Our own uid.
pub fn our_uid() -> u32 {
    nix::unistd::getuid().as_raw()
}

/// A listening socket. Its file is removed by `remove` (the browser does on quit).
#[derive(Debug)]
pub struct Server {
    path: PathBuf,
}

impl Server {
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Removes the socket's file, so no client connects to a browser that is going away. The
    /// accept thread stays blocked until the process ends.
    pub fn remove(&self) {
        match std::fs::remove_file(&self.path) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => log(&format!("{}: {e}", self.path.display())),
        }
    }
}

/// Opens the socket of `world` if R9 allows it (`allowed`), and serves it: `Ok(None)` when it is
/// not allowed (no file is created). `profile_dir` is the world's profile folder and `tmp` the
/// per-user temporary folder (the fallback when the path is too long).
pub fn open(
    world: &World,
    script_socket: bool,
    profile_dir: &Path,
    tmp: &Path,
    forward: Forward,
) -> io::Result<Option<Server>> {
    if !allowed(world, script_socket) {
        return Ok(None);
    }
    let path = emblem_store::script_socket_path(profile_dir, world, tmp).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "no socket path fits in sun_path (104 bytes)",
        )
    })?;
    let listener = bind(&path)?;
    serve(listener, our_uid(), peer_uid, forward)?;
    Ok(Some(Server { path }))
}

/// Binds a Unix socket at `path`: a stale file there is removed first, and the socket is made
/// `0600` once bound.
pub fn bind(path: &Path) -> io::Result<UnixListener> {
    match std::fs::remove_file(path) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let listener = UnixListener::bind(path)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(SOCKET_MODE))?;
    Ok(listener)
}

/// Starts the accept thread on `listener`: a connection from a uid other than `ours` (as
/// `peer_uid` says; a failed check counts as other) is closed at once, every other gets its
/// reader and writer threads.
pub fn serve(
    listener: UnixListener,
    ours: u32,
    peer_uid: PeerUid,
    forward: Forward,
) -> io::Result<()> {
    std::thread::Builder::new()
        .name("emblem-script-accept".to_owned())
        .spawn(move || {
            for stream in listener.incoming() {
                match stream {
                    Ok(stream) => admit(stream, ours, peer_uid, &forward),
                    Err(e) => {
                        log(&format!("script socket: accept: {e}"));
                        std::thread::sleep(ACCEPT_BACKOFF);
                    }
                }
            }
        })
        .map(drop)
}

/// The peer check, then the connection's threads.
fn admit(stream: UnixStream, ours: u32, peer_uid: PeerUid, forward: &Forward) {
    match peer_uid(&stream) {
        Ok(uid) if uid == ours => {}
        Ok(uid) => {
            log(&format!(
                "script socket: refused a connection from uid {uid}"
            ));
            close(&stream);
            return;
        }
        Err(e) => {
            log(&format!(
                "script socket: refused a connection (no peer uid: {e})"
            ));
            close(&stream);
            return;
        }
    }
    let writer = match stream.try_clone() {
        Ok(w) => w,
        Err(e) => {
            log(&format!("script socket: {e}"));
            close(&stream);
            return;
        }
    };
    let (to_writer, lines) = mpsc::channel::<String>();
    let spawned = std::thread::Builder::new()
        .name("emblem-script-write".to_owned())
        .spawn(move || write_loop(writer, &lines))
        .and_then(|_| {
            let forward = Arc::clone(forward);
            std::thread::Builder::new()
                .name("emblem-script-read".to_owned())
                .spawn(move || read_loop(stream, &to_writer, &forward))
        });
    if let Err(e) = spawned {
        log(&format!("script socket: no thread for a connection: {e}"));
    }
}

fn close(stream: &UnixStream) {
    // Err when the peer has already gone: closed either way.
    let _closed = stream.shutdown(Shutdown::Both);
}

/// Writes each response line until every sender is gone or the peer has closed.
fn write_loop(mut stream: UnixStream, lines: &mpsc::Receiver<String>) {
    for mut line in lines {
        line.push('\n');
        if stream.write_all(line.as_bytes()).is_err() {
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

/// Reads request lines until the end of the stream, an oversized line (which closes the
/// connection) or a browser that is gone.
fn read_loop(stream: UnixStream, to_writer: &mpsc::Sender<String>, forward: &Forward) {
    let mut reader = match stream.try_clone() {
        Ok(s) => BufReader::new(s),
        Err(e) => {
            log(&format!("script socket: {e}"));
            close(&stream);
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
                close(&stream);
                return;
            }
        };
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        match parse_line(&line) {
            Ok(Wire { id, cmd, params }) => {
                let reply = Responder::new(id, to_writer.clone());
                if !forward(Request { cmd, params, reply }) {
                    close(&stream);
                    return;
                }
            }
            Err(message) => {
                let bad = Err(EngineError::new(ErrorCode::BadParams, message));
                let _gone = to_writer.send(response_line(None, &bad));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;
    use std::sync::Arc as StdArc;

    use emblem_domain::{BrowserState, SessionDoc, TabOrigin};
    use emblem_engine::{Call, Engine, Host, Registry, WebEngine, cmds};
    use emblem_primitives::TabId;
    use emblem_testkit::{FakeClock, FakeHost, FakeWeb};

    // ---- a fake browser ------------------------------------------------------------------------

    /// Answers `echo` at once with its params, `fail` with `not-found`, and `later` with a
    /// `Pending` whose reply it holds already when `nested` is set (as a page that answers inside
    /// `execute` would), or that `land` adds later.
    #[derive(Default)]
    struct Fake {
        next: u64,
        nested: bool,
        replies: VecDeque<(ReplyId, Result<Value, EngineError>)>,
        ran: Vec<String>,
    }

    impl Fake {
        fn land(&mut self, id: ReplyId, v: Value) {
            self.replies.push_back((id, Ok(v)));
        }
    }

    impl Target for Fake {
        fn execute(&mut self, cmd: &str, params: Value) -> Result<Outcome<Value>, EngineError> {
            self.ran.push(cmd.to_owned());
            match cmd {
                "echo" => Ok(Outcome::Ready(params)),
                "later" => {
                    self.next += 1;
                    let id = ReplyId(self.next);
                    if self.nested {
                        self.land(id, json!("early"));
                    }
                    Ok(Outcome::Pending(id))
                }
                _ => Err(EngineError::new(
                    ErrorCode::NotFound,
                    format!("no command `{cmd}`"),
                )),
            }
        }

        fn take_reply(&mut self, id: ReplyId) -> Option<Result<Value, EngineError>> {
            let at = self.replies.iter().position(|(r, _)| *r == id)?;
            self.replies.remove(at).map(|(_, v)| v)
        }
    }

    fn request(id: u64, cmd: &str) -> (Request, mpsc::Receiver<String>) {
        let (tx, rx) = mpsc::channel();
        let req = Request {
            cmd: cmd.to_owned(),
            params: json!({ "n": id }),
            reply: Responder::new(id, tx),
        };
        (req, rx)
    }

    fn line(rx: &mpsc::Receiver<String>) -> Value {
        let text = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        serde_json::from_str(&text).unwrap()
    }

    // ---- the router -------------------------------------------------------------------------

    #[test]
    fn pending_reply_that_arrives_before_execute_returns_is_answered() {
        let mut fake = Fake {
            nested: true,
            ..Fake::default()
        };
        let mut router = Router::default();
        let (req, rx) = request(4, "later");
        router.handle(req, &mut fake);
        // Answered from the map right after `execute`, with nothing left parked.
        assert_eq!(line(&rx), json!({ "id": 4, "ok": "early" }));
        assert_eq!(router.parked(), 0);
        assert!(fake.replies.is_empty());
    }

    #[test]
    fn pending_reply_that_lands_later_is_answered_on_drain() {
        let mut fake = Fake::default();
        let mut router = Router::default();
        let (first, rx1) = request(1, "later");
        let (second, rx2) = request(2, "later");
        router.handle(first, &mut fake);
        router.handle(second, &mut fake);
        assert_eq!(router.parked(), 2);
        assert!(rx1.try_recv().is_err());
        // The second lands first; a reply nobody waits for stays with the host.
        fake.land(ReplyId(2), json!("two"));
        fake.land(ReplyId(77), json!("other"));
        router.drain(&mut fake);
        assert_eq!(line(&rx2), json!({ "id": 2, "ok": "two" }));
        assert!(rx1.try_recv().is_err());
        fake.land(ReplyId(1), json!("one"));
        router.drain(&mut fake);
        assert_eq!(line(&rx1), json!({ "id": 1, "ok": "one" }));
        assert_eq!(router.parked(), 0);
        assert_eq!(fake.replies.len(), 1);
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

    // ---- the protocol -----------------------------------------------------------------------

    #[test]
    fn requests_parse_and_responses_carry_the_wire_codes() {
        assert_eq!(
            parse_line(br#"{"id":1,"cmd":"window.probe","params":{},"extra":true}"#),
            Ok(Wire {
                id: 1,
                cmd: "window.probe".to_owned(),
                params: json!({}),
            })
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

    /// A served socket in a fresh folder, whose requests a "main thread" of the test runs on a
    /// `Fake` through a `Router`.
    struct Served {
        _dir: tempfile::TempDir,
        path: PathBuf,
        forwarded: StdArc<std::sync::atomic::AtomicUsize>,
    }

    fn served(peer: PeerUid) -> Served {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("script.sock");
        // A stale file is replaced.
        std::fs::write(&path, b"stale").unwrap();
        let listener = bind(&path).unwrap();
        let (tx, rx) = mpsc::channel::<Request>();
        let forwarded = StdArc::new(std::sync::atomic::AtomicUsize::new(0));
        let count = StdArc::clone(&forwarded);
        let tx = std::sync::Mutex::new(tx);
        let forward: Forward = Arc::new(move |r| {
            count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            tx.lock().map(|tx| tx.send(r).is_ok()).unwrap_or(false)
        });
        std::thread::spawn(move || {
            let mut fake = Fake::default();
            let mut router = Router::default();
            for req in rx {
                router.handle(req, &mut fake);
            }
        });
        serve(listener, our_uid(), peer, forward).unwrap();
        Served {
            _dir: dir,
            path,
            forwarded,
        }
    }

    struct Client {
        stream: UnixStream,
        reader: BufReader<UnixStream>,
    }

    impl Client {
        fn connect(path: &Path) -> Client {
            let stream = UnixStream::connect(path).unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(10)))
                .unwrap();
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
        let s = served(peer_uid);
        let mode = std::fs::metadata(&s.path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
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
    }

    fn other_uid(_: &UnixStream) -> io::Result<u32> {
        Ok(our_uid().wrapping_add(1))
    }

    fn no_uid(_: &UnixStream) -> io::Result<u32> {
        Err(io::Error::other("no peer"))
    }

    #[test]
    fn peer_uid_mismatch_rejected() {
        let peers: [PeerUid; 2] = [other_uid, no_uid];
        for peer in peers {
            let s = served(peer);
            let mut c = Client::connect(&s.path);
            // Closed before anything is read: the request goes nowhere and nothing comes back.
            let _maybe_closed = c
                .stream
                .write_all(b"{\"id\":1,\"cmd\":\"echo\",\"params\":1}\n");
            assert_eq!(c.recv(), None);
            assert_eq!(s.forwarded.load(std::sync::atomic::Ordering::SeqCst), 0);
        }
    }

    #[test]
    fn malformed_line_keeps_connection() {
        let s = served(peer_uid);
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

    #[test]
    fn oversized_line_closes_connection() {
        let s = served(peer_uid);
        // A line of exactly MAX_LINE bytes is read (the padding is JSON whitespace).
        let mut c = Client::connect(&s.path);
        let req = r#"{"id":1,"cmd":"echo","params":"max"}"#;
        let padded = format!("{req}{}", " ".repeat(MAX_LINE - req.len()));
        assert_eq!(padded.len(), MAX_LINE);
        c.send(&padded);
        assert_eq!(c.recv(), Some(json!({ "id": 1, "ok": "max" })));
        // One byte more, and the connection is closed: the next request is not answered.
        let mut c = Client::connect(&s.path);
        let writer = c.stream.try_clone().unwrap();
        let sent = std::thread::spawn(move || {
            let mut writer = writer;
            let long = vec![b'x'; MAX_LINE + 1];
            // Fails once the server has closed: that is the point.
            let _closed = writer
                .write_all(&long)
                .and_then(|()| writer.write_all(b"\n{\"id\":2,\"cmd\":\"echo\",\"params\":2}\n"));
        });
        assert_eq!(c.recv(), None);
        sent.join().unwrap();
        assert_eq!(s.forwarded.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    fn forward_nowhere() -> Forward {
        Arc::new(|_| false)
    }

    #[test]
    fn socket_absent_on_real_world_without_setting() {
        let dir = tempfile::tempdir().unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let none = open(
            &World::Real,
            false,
            dir.path(),
            tmp.path(),
            forward_nowhere(),
        )
        .unwrap();
        assert!(none.is_none());
        assert!(!dir.path().join("script.sock").exists());
        assert_eq!(std::fs::read_dir(tmp.path()).unwrap().count(), 0);
        // Switched on, the real world has one; so does a test world, always.
        for (world, on) in [(World::Real, true), (World::parse("t1").unwrap(), false)] {
            let server = open(&world, on, dir.path(), tmp.path(), forward_nowhere())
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
        let tmp = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        let long = home.path().join("p".repeat(110));
        std::fs::create_dir_all(&long).unwrap();
        let t1 = World::parse("t1").unwrap();
        let server = open(&t1, false, &long, tmp.path(), forward_nowhere())
            .unwrap()
            .unwrap();
        assert_eq!(server.path(), tmp.path().join("emblem-t1.sock"));
        let mode = std::fs::metadata(server.path())
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
        assert!(!long.join("script.sock").exists());
        UnixStream::connect(server.path()).unwrap();
        server.remove();
    }

    // ---- bench tabs, at the engine ----------------------------------------------------------

    /// The router over a real engine with the fakes of `emblem-testkit`.
    struct EngineTarget {
        engine: Engine,
        web: FakeWeb,
        host: FakeHost,
    }

    impl Target for EngineTarget {
        fn execute(&mut self, cmd: &str, params: Value) -> Result<Outcome<Value>, EngineError> {
            let web: &mut dyn WebEngine = &mut self.web;
            let host: &mut dyn Host = &mut self.host;
            self.engine.execute(cmd, params, Call::script(), web, host)
        }
        fn take_reply(&mut self, id: ReplyId) -> Option<Result<Value, EngineError>> {
            let at = self.host.replies.iter().position(|(r, _)| *r == id)?;
            Some(self.host.replies.remove(at).1)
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
        let (tx, rx) = mpsc::channel();
        router.handle(
            Request {
                cmd: "tab.new".to_owned(),
                params: json!({ "url": "https://bench.example/" }),
                reply: Responder::new(1, tx),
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
