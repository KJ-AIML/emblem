//! The connection to the world's script socket (`apps/emblem/src/script.rs`): newline-delimited
//! JSON, `{"id", "cmd", "params"}` out, `{"id", "ok"}` or `{"id", "err": {"code", "message"}}` back.
//!
//! **One request at a time.** `Link::call` sends one request and waits for its answer; the server
//! handles one tool call at a time, so there is never a second request in flight. Ids are made
//! here (a counter); an answer under another id is somebody else's and is ignored.
//!
//! **Who is on the other end** is checked straight after the connect (`sock::peer`: `getpeereid`, or the pipe's owner), before
//! anything is sent: a socket planted at the expected path by another user never receives a
//! command (R9).
//!
//! **Bounded.** Every call has a deadline that covers connect-to-answer: each read is given what is
//! left of it, so a server that sends a byte at a time cannot stretch it. An answer line over
//! `MAX_REPLY_LINE` is refused. After any failure the connection is dropped, and the next call
//! connects again (a dead socket gives a clear error each time, and a restarted Emblem is found).
//!
//! **A connection that holds an agent session is never replaced** (MCP 3g). Emblem binds an
//! approved session to the connection it was asked on, so once the tools `hold` it, a closed
//! connection is the session's end (Stop, Agent access off, idle, sleep, quit): the link does not
//! connect again, and every later call fails with `CallError::Closed` before anything is sent.
//! Connecting again would be a new, plain connection: refused on the real profile, but a test
//! world's plain script calls can do everything. A call that times out keeps a held connection
//! open (its late answer is skipped by its id), so a slow page does not end the session. Only
//! `release` (a new session is asked for, which the person approves again) lets it connect anew.

use std::io::{self, Read as _, Write as _};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::sock::{self, Stream, User};

/// The longest answer line read, in bytes. A page's text can be large; past this the answer is
/// refused and the connection dropped.
pub const MAX_REPLY_LINE: usize = 8 << 20;

/// The longest engine message kept, in characters. Emblem's gate sentences are kept whole (the
/// longest quotes an 80-character element name and an origin of up to 253 bytes).
const MAX_MESSAGE_CHARS: usize = 600;

/// How the server's user is read: `sock::peer` for real, anything in a test.
pub type PeerUser = fn(&Stream) -> io::Result<User>;

/// Why a call did not give an answer. Each is turned into a short fixed message for the agent
/// (`tools::explain`); nothing of the socket's path or of an error text of the system is passed on.
#[derive(Debug, PartialEq, Eq)]
pub enum CallError {
    /// Nothing is listening (no Emblem on that world, or it has gone).
    NotRunning,
    /// The server on the socket is not run by the user running this program (or that cannot be
    /// read): nothing was sent.
    Foreign,
    /// Emblem answered `busy`: too many connections, or too many requests waiting. Nothing ran.
    Busy,
    /// No answer within the time allowed.
    TimedOut,
    /// Emblem closed the connection before it answered.
    Closed,
    /// An answer line over `MAX_REPLY_LINE`.
    TooLarge,
    /// An answer that is not one (not JSON, no `ok` or `err`, an `err` without strings).
    Malformed,
    /// Any other failure to talk to the socket.
    Io,
    /// The engine refused or failed the command: its code (one of the known ones, else `error`)
    /// and its message, shortened and cleaned.
    Engine { code: &'static str, message: String },
    /// Never made by the link: the tools refuse to send anything once their agent session has
    /// ended (MCP 3g), and say why.
    SessionOver,
}

/// The error codes of the wire (`ErrorCode::as_str`): anything else is reported as `error`.
const CODES: [&str; 12] = [
    "bad-params",
    "not-found",
    "surface-denied",
    "gesture-required",
    "unavailable",
    "locked",
    "store",
    "web-engine",
    "timeout",
    "internal",
    "egress-denied",
    "busy",
];

/// Whether the connection carries an agent session (see the module docs).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Hold {
    /// Plain: any failure drops the connection and the next call connects again.
    Free,
    /// The connection holds a session: it is never replaced.
    Holding,
    /// It held one and has closed: nothing is sent until `release`.
    Lost,
}

/// A live connection and what was read from it past the last line.
struct Conn {
    stream: Stream,
    /// Bytes read after the last full line.
    pending: Vec<u8>,
    /// How many of `pending` were already searched for a newline (so a long line is scanned once).
    scanned: usize,
}

pub struct Link {
    socket: PathBuf,
    peer: PeerUser,
    ours: Option<User>,
    conn: Option<Conn>,
    next_id: u64,
    /// Whether the request of the latest `exchange` may have reached the server.
    sent: bool,
    hold: Hold,
}

/// Is the server, whose user is `peer`, one we may talk to: ourselves, nobody else. A user that could
/// not be read, theirs or ours, is nobody.
pub fn server_is_ours(peer: &io::Result<User>, ours: Option<&User>) -> bool {
    matches!((peer, ours), (Ok(peer), Some(ours)) if peer == ours)
}

impl Link {
    /// A link to `socket`, which only a server run by us may answer.
    pub fn new(socket: PathBuf) -> Link {
        Link::with_peer(socket, sock::peer, sock::us().ok())
    }

    /// `new` with the way the server's user is read, and ours, given (tests).
    pub fn with_peer(socket: PathBuf, peer: PeerUser, ours: Option<User>) -> Link {
        Link {
            socket,
            peer,
            ours,
            conn: None,
            next_id: 1,
            sent: false,
            hold: Hold::Free,
        }
    }

    /// The connection now holds an agent session: from here on it is never replaced. Nothing to
    /// hold without a connection (the next call fails as a lost one).
    pub fn hold(&mut self) {
        self.hold = if self.conn.is_some() {
            Hold::Holding
        } else {
            Hold::Lost
        };
    }

    /// Is a held connection gone (the session with it)?
    pub fn lost(&self) -> bool {
        self.hold == Hold::Lost
    }

    /// A new session is about to be asked for: a lost connection may be replaced by a new one. A
    /// connection still open is kept (Emblem replaces its old session when the new one is
    /// approved).
    pub fn release(&mut self) {
        if self.hold == Hold::Lost {
            self.conn = None;
        }
        self.hold = Hold::Free;
    }

    /// The socket this link connects to.
    pub fn socket(&self) -> &std::path::Path {
        &self.socket
    }

    /// Runs `cmd` with `params` and waits for its answer until `deadline`.
    pub fn call(
        &mut self,
        cmd: &str,
        params: Value,
        deadline: Instant,
    ) -> Result<Value, CallError> {
        match self.hold {
            Hold::Lost => return Err(CallError::Closed),
            Hold::Holding if self.conn.is_none() => {
                self.hold = Hold::Lost;
                return Err(CallError::Closed);
            }
            Hold::Free | Hold::Holding => {}
        }
        let reused = self.conn.is_some();
        let mut out = self.exchange(cmd, &params, deadline);
        // A connection kept from the last call may have been closed by the server since (Emblem was
        // restarted; a server that closes after each answer). Found so before the request left, it is
        // not a failure of this request: once, on a new connection. Never for a held one: its
        // session went with it.
        if self.hold == Hold::Free && reused && out == Err(CallError::Closed) && !self.sent {
            self.conn = None;
            out = self.exchange(cmd, &params, deadline);
        }
        // A connection is kept only after an answer: after any failure the next call starts over.
        // A held one is kept after a timeout too, and lost after anything else.
        let keep = matches!(
            (&out, self.hold),
            (Ok(_) | Err(CallError::Engine { .. }), _) | (Err(CallError::TimedOut), Hold::Holding)
        );
        if !keep {
            self.conn = None;
            if self.hold == Hold::Holding {
                self.hold = Hold::Lost;
            }
        }
        out
    }

    fn connect(&self) -> Result<Conn, CallError> {
        let stream = Stream::connect(&self.socket).map_err(|_| CallError::NotRunning)?;
        if !server_is_ours(&(self.peer)(&stream), self.ours.as_ref()) {
            return Err(CallError::Foreign);
        }
        Ok(Conn {
            stream,
            pending: Vec::new(),
            scanned: 0,
        })
    }

    /// One request and its answer, on the connection (made when there is none). `self.sent` says
    /// whether the request may have reached the server.
    fn exchange(
        &mut self,
        cmd: &str,
        params: &Value,
        deadline: Instant,
    ) -> Result<Value, CallError> {
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1);
        self.sent = false;
        if self.conn.is_none() {
            self.conn = Some(self.connect()?);
        }
        let Some(conn) = self.conn.as_mut() else {
            return Err(CallError::Io);
        };
        let mut line = json!({ "id": id, "cmd": cmd, "params": params }).to_string();
        line.push('\n');
        // macOS refuses to set a timeout on a socket whose peer has closed (`EINVAL`): that is a
        // closed connection, not a bug.
        conn.stream
            .set_write_timeout(Some(left(deadline)?))
            .map_err(|_| CallError::Closed)?;
        // A write that fails because the server has gone left nothing with it; any other end of a
        // write, even a partial one, may have delivered the request.
        if let Err(e) = conn.stream.write_all(line.as_bytes()) {
            self.sent = !matches!(
                e.kind(),
                io::ErrorKind::BrokenPipe | io::ErrorKind::ConnectionReset
            );
            return Err(write_error(&e));
        }
        self.sent = true;
        loop {
            let text = read_line(conn, deadline)?;
            let answer: Value = serde_json::from_slice(&text).map_err(|_| CallError::Malformed)?;
            let Some(answer) = answer.as_object() else {
                return Err(CallError::Malformed);
            };
            match answer.get("id") {
                Some(Value::Number(n)) if n.as_u64() == Some(id) => {}
                // The server's own refusal of the connection or of a line it could not read:
                // addressed to nobody, so to us.
                Some(Value::Null) if answer.contains_key("err") => {}
                // The answer of another request: not ours.
                Some(_) => continue,
                None => return Err(CallError::Malformed),
            }
            return match (answer.get("ok"), answer.get("err")) {
                (Some(ok), None) => Ok(ok.clone()),
                (None, Some(err)) => Err(engine_error(err)),
                _ => Err(CallError::Malformed),
            };
        }
    }
}

/// What is left of the time until `deadline`; a call that is out of it has timed out.
fn left(deadline: Instant) -> Result<Duration, CallError> {
    deadline
        .checked_duration_since(Instant::now())
        .filter(|d| !d.is_zero())
        .ok_or(CallError::TimedOut)
}

fn write_error(e: &io::Error) -> CallError {
    match e.kind() {
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut => CallError::TimedOut,
        io::ErrorKind::BrokenPipe | io::ErrorKind::ConnectionReset => CallError::Closed,
        _ => CallError::Io,
    }
}

/// Reads one line (without its newline) from the connection before `deadline`, never holding more
/// than `MAX_REPLY_LINE` bytes.
fn read_line(conn: &mut Conn, deadline: Instant) -> Result<Vec<u8>, CallError> {
    let mut chunk = [0_u8; 16 * 1024];
    loop {
        let fresh = conn.pending.get(conn.scanned..).unwrap_or_default();
        if let Some(offset) = fresh.iter().position(|b| *b == b'\n') {
            let at = conn.scanned.saturating_add(offset);
            let mut line: Vec<u8> = conn.pending.drain(..=at).collect();
            conn.scanned = 0;
            line.pop();
            return Ok(line);
        }
        conn.scanned = conn.pending.len();
        if conn.pending.len() > MAX_REPLY_LINE {
            return Err(CallError::TooLarge);
        }
        // Each read gets what is left of the time, so a slow trickle cannot outlast the deadline.
        // macOS refuses to set a timeout on a socket whose peer has closed (`EINVAL`), but what the
        // peer wrote before it closed can still be read, and a read cannot wait for more: it is done
        // without waiting, so the last answer of a server that closes after it (the `busy` line of a
        // refused connection) is not lost.
        let waits = conn.stream.set_read_timeout(Some(left(deadline)?)).is_ok();
        if !waits {
            sock::read_without_waiting(&conn.stream).map_err(|_| CallError::Closed)?;
        }
        match conn.stream.read(&mut chunk) {
            Ok(0) => return Err(CallError::Closed),
            Ok(n) => conn
                .pending
                .extend_from_slice(chunk.get(..n).unwrap_or_default()),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) =>
            {
                // Without a timeout set, nothing was waited for: the peer has nothing more to send.
                return Err(if waits {
                    CallError::TimedOut
                } else {
                    CallError::Closed
                });
            }
            Err(e) if matches!(e.kind(), io::ErrorKind::ConnectionReset) => {
                return Err(CallError::Closed);
            }
            Err(_) => return Err(CallError::Io),
        }
    }
}

/// The `err` of an answer, as a `CallError`: `busy` is its own, a known code is kept, anything
/// else is `error`; the message is cut and cleaned. An `err` of the wrong shape is malformed.
fn engine_error(err: &Value) -> CallError {
    let (Some(code), Some(message)) = (
        err.get("code").and_then(Value::as_str),
        err.get("message").and_then(Value::as_str),
    ) else {
        return CallError::Malformed;
    };
    // The socket's own `busy` (`apps/emblem/src/script.rs`: "too many connections ...", "too many
    // requests are waiting ...") passes by itself. A `busy` that a command gives (the script's 64
    // tabs are open) does not: it keeps its sentence, as any other code does.
    if code == "busy" && message.starts_with("too many ") {
        return CallError::Busy;
    }
    let code = CODES
        .iter()
        .find(|known| **known == code)
        .unwrap_or(&"error");
    let message: String = message
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_MESSAGE_CHARS)
        .collect();
    CallError::Engine { code, message }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fakes::{Reply, err, fake, ok};
    use crate::sock::{Listener, test_address};
    use std::io::{BufRead as _, BufReader};

    fn soon() -> Instant {
        Instant::now() + Duration::from_secs(5)
    }

    #[test]
    fn a_call_is_answered_and_the_ids_are_ours() {
        let (_dir, socket, seen) = fake(|r| ok(r, json!({ "echo": r["params"] })));
        let mut link = Link::new(socket);
        assert_eq!(
            link.call("window.probe", json!({ "a": 1 }), soon()),
            Ok(json!({ "echo": { "a": 1 } }))
        );
        assert_eq!(
            link.call("tab.close", json!({}), soon()),
            Ok(json!({ "echo": {} }))
        );
        let first = seen.recv().unwrap();
        let second = seen.recv().unwrap();
        assert_eq!(
            first,
            json!({ "id": 1, "cmd": "window.probe", "params": { "a": 1 } })
        );
        assert_eq!(second["id"], 2);
    }

    #[test]
    fn an_answer_under_another_id_is_ignored() {
        let (_dir, socket, _seen) = fake(|r| {
            // Someone else's answer first, then ours.
            let stale = json!({ "id": 999, "ok": "not yours" }).to_string();
            let mine = json!({ "id": r["id"], "ok": "mine" }).to_string();
            Reply::Raw(format!("{stale}\n{mine}\n").into_bytes())
        });
        let mut link = Link::new(socket);
        assert_eq!(link.call("x", json!({}), soon()), Ok(json!("mine")));
    }

    /// `busy` from the socket (its caps on connections and waiting requests: "too many ...") is
    /// `CallError::Busy`, "try again in a moment". A `busy` from a command is a state that does not
    /// pass by itself (the script's 64 tabs are open): it keeps its own sentence, so an agent is
    /// not told to retry what only closing a tab will fix.
    #[test]
    fn a_busy_from_a_command_keeps_its_sentence_and_one_from_the_socket_does_not() {
        let sentence = "a script may keep at most 64 tabs it opened; close one first";
        assert_eq!(
            engine_error(&json!({ "code": "busy", "message": sentence })),
            CallError::Engine {
                code: "busy",
                message: sentence.to_owned()
            }
        );
        for socket in [
            "too many connections (16 are open): try again later",
            "too many requests are waiting for an answer (256): try again later",
        ] {
            assert_eq!(
                engine_error(&json!({ "code": "busy", "message": socket })),
                CallError::Busy,
                "{socket}"
            );
        }
    }

    /// Each failure has its own error, the connection is dropped after it, and the next call
    /// works again.
    #[test]
    fn every_failure_is_an_error_and_the_next_call_starts_over() {
        let mode = std::sync::Arc::new(std::sync::Mutex::new(0_u32));
        let seen_mode = std::sync::Arc::clone(&mode);
        let (_dir, socket, _seen) = fake(move |r| {
            let m = *seen_mode.lock().unwrap();
            match m {
                0 => ok(r, json!("fine")),
                1 => err(r, "not-found", "no tab 9"),
                2 => err(r, "busy", "too many requests are waiting"),
                3 => Reply::Close,
                4 => Reply::HalfThenClose("{\"id\":1,\"ok\":\"tru".to_owned()),
                5 => Reply::Line("not json".to_owned()),
                6 => Reply::Line("[1,2]".to_owned()),
                7 => Reply::Line(json!({ "id": r["id"] }).to_string()),
                8 => Reply::Line(json!({ "id": r["id"], "err": { "code": 5 } }).to_string()),
                9 => Reply::Line(json!({ "id": r["id"], "ok": 1, "err": {} }).to_string()),
                10 => err(r, "made-up", "a\u{1b}[31mred\ntext"),
                11 => Reply::Line(
                    json!({ "id": null, "err": { "code": "busy", "message": "too many connections" } })
                        .to_string(),
                ),
                12 => Reply::Line(
                    json!({ "id": null, "err": { "code": "bad-params", "message": "x" } })
                        .to_string(),
                ),
                13 => Reply::Raw(vec![b'x'; MAX_REPLY_LINE + 4096]),
                _ => Reply::Silence,
            }
        });
        let mut link = Link::new(socket);
        let mut call = |m: u32, within: Duration| {
            *mode.lock().unwrap() = m;
            link.call("x", json!({}), Instant::now() + within)
        };
        let long = Duration::from_secs(5);
        assert_eq!(call(0, long), Ok(json!("fine")));
        assert_eq!(
            call(1, long),
            Err(CallError::Engine {
                code: "not-found",
                message: "no tab 9".to_owned()
            })
        );
        assert_eq!(call(2, long), Err(CallError::Busy));
        assert_eq!(call(3, long), Err(CallError::Closed));
        assert_eq!(call(4, long), Err(CallError::Closed));
        assert_eq!(call(5, long), Err(CallError::Malformed));
        assert_eq!(call(6, long), Err(CallError::Malformed));
        assert_eq!(call(7, long), Err(CallError::Malformed));
        assert_eq!(call(8, long), Err(CallError::Malformed));
        assert_eq!(call(9, long), Err(CallError::Malformed));
        // An unknown code is `error`, the message has no control character.
        assert_eq!(
            call(10, long),
            Err(CallError::Engine {
                code: "error",
                message: "a[31mredtext".to_owned()
            })
        );
        // The server's own refusals (`id` null) are the answer to the request that was sent.
        assert_eq!(call(11, long), Err(CallError::Busy));
        assert_eq!(
            call(12, long),
            Err(CallError::Engine {
                code: "bad-params",
                message: "x".to_owned()
            })
        );
        assert_eq!(call(13, long), Err(CallError::TooLarge));
        // Silence: the call ends at its deadline, not before and not long after.
        let begun = Instant::now();
        assert_eq!(
            call(14, Duration::from_millis(200)),
            Err(CallError::TimedOut)
        );
        assert!(begun.elapsed() >= Duration::from_millis(190));
        assert!(begun.elapsed() < Duration::from_secs(3));
        // And it still works after all of that.
        assert_eq!(call(0, long), Ok(json!("fine")));
    }

    #[test]
    fn a_trickle_cannot_outlast_the_deadline() {
        // The server sends a byte every 20 ms and never a newline: the call ends at its deadline.
        let dir = tempfile::tempdir().unwrap();
        let socket = test_address(dir.path());
        let listener = Listener::bind(&socket).unwrap();
        std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut buf = [0_u8; 256];
                let _ = io::Read::read(&mut stream, &mut buf);
                for _ in 0..500 {
                    if stream.write_all(b"x").is_err() {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
            }
        });
        let mut link = Link::new(socket);
        let begun = Instant::now();
        let out = link.call("x", json!({}), Instant::now() + Duration::from_millis(300));
        assert_eq!(out, Err(CallError::TimedOut));
        assert!(
            begun.elapsed() < Duration::from_secs(3),
            "{:?}",
            begun.elapsed()
        );
    }

    #[test]
    fn no_server_is_not_running_and_the_server_is_found_when_it_comes() {
        let dir = tempfile::tempdir().unwrap();
        let socket = test_address(dir.path());
        let mut link = Link::new(socket.clone());
        assert_eq!(
            link.call("x", json!({}), soon()),
            Err(CallError::NotRunning)
        );
        // A file that is not a socket is no server either.
        let file = dir.path().join("file");
        std::fs::write(&file, b"x").unwrap();
        assert_eq!(
            Link::new(file).call("x", json!({}), soon()),
            Err(CallError::NotRunning)
        );
        // Emblem starts: the next call finds it.
        let listener = Listener::bind(&socket).unwrap();
        std::thread::spawn(move || {
            if let Ok((stream, _)) = listener.accept() {
                let mut writer = stream.try_clone().unwrap();
                let mut text = String::new();
                if BufReader::new(stream).read_line(&mut text).is_ok() {
                    let r: Value = serde_json::from_str(&text).unwrap();
                    let _ = writeln!(writer, "{}", json!({ "id": r["id"], "ok": "up" }));
                }
            }
        });
        assert_eq!(link.call("x", json!({}), soon()), Ok(json!("up")));
    }

    /// What a server wrote before it closed is still there to read, whatever the platform says when
    /// a timeout is set on the closed socket (macOS answers `EINVAL`, which this used to take for a
    /// closed connection and lose the answer: the `busy` line of a refused connection, or any answer
    /// of a server that closes after it). The server has gone before the read, so this is not a
    /// race: it failed every time before.
    #[test]
    fn an_answer_written_before_the_server_closed_is_still_read() {
        let dir = tempfile::tempdir().unwrap();
        let socket = test_address(dir.path());
        let listener = Listener::bind(&socket).unwrap();
        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut writer = stream.try_clone().unwrap();
            let mut text = String::new();
            BufReader::new(stream).read_line(&mut text).unwrap();
            writeln!(
                writer,
                "{}",
                json!({ "id": null, "err": { "code": "busy", "message": "m" } })
            )
            .unwrap();
        });
        let stream = Stream::connect(&socket).unwrap();
        (&stream).write_all(b"{}\n").unwrap();
        // The server has answered and closed before anything is read.
        server.join().unwrap();
        let mut conn = Conn {
            stream,
            pending: Vec::new(),
            scanned: 0,
        };
        let line = read_line(&mut conn, soon()).unwrap();
        let answer: Value = serde_json::from_slice(&line).unwrap();
        assert_eq!(answer["err"]["code"], "busy");
        // And once it is all read, the end is the end.
        assert_eq!(read_line(&mut conn, soon()), Err(CallError::Closed));
    }

    /// The server answers and closes, every time (as a refusal does): each call gets its answer, the
    /// later ones on a new connection, because the old one was found dead before the request was sent.
    /// The test waits for each close, so what the client finds is the same every time.
    #[test]
    fn a_connection_the_server_closed_is_replaced_for_the_next_call() {
        let dir = tempfile::tempdir().unwrap();
        let socket = test_address(dir.path());
        let listener = Listener::bind(&socket).unwrap();
        let (closed, closes) = std::sync::mpsc::channel::<()>();
        std::thread::spawn(move || {
            while let Ok((stream, _)) = listener.accept() {
                let mut writer = stream.try_clone().unwrap();
                let mut text = String::new();
                let mut reader = BufReader::new(stream);
                if reader.read_line(&mut text).is_err() {
                    return;
                }
                let Ok(r) = serde_json::from_str::<Value>(&text) else {
                    return;
                };
                let _ = writeln!(writer, "{}", json!({ "id": r["id"], "ok": "again" }));
                drop(writer);
                drop(reader);
                let _ = closed.send(());
            }
        });
        let mut link = Link::new(socket);
        for n in 0..6 {
            assert_eq!(
                link.call("x", json!({}), soon()),
                Ok(json!("again")),
                "call {n}"
            );
            closes.recv_timeout(Duration::from_secs(5)).unwrap();
        }
    }

    /// A held connection (an agent session's) is never replaced: once the server closes it, every
    /// call fails as closed and nothing is sent, on no connection; a timeout keeps it. `release`
    /// lets the next call connect anew.
    #[test]
    fn a_held_connection_is_never_replaced() {
        let (_dir, socket, seen) = fake(|r| match r["cmd"].as_str().unwrap() {
            "close" => Reply::Close,
            "slow" => {
                std::thread::sleep(Duration::from_millis(400));
                ok(r, json!("late"))
            }
            _ => ok(r, json!("fine")),
        });
        let mut link = Link::new(socket);
        // Nothing to hold before a connection: lost at once.
        link.hold();
        assert!(link.lost());
        assert_eq!(link.call("x", json!({}), soon()), Err(CallError::Closed));
        link.release();
        assert_eq!(link.call("x", json!({}), soon()), Ok(json!("fine")));
        link.hold();
        assert!(!link.lost());
        // A timeout keeps the held connection; the late answer is skipped by its id.
        assert_eq!(
            link.call(
                "slow",
                json!({}),
                Instant::now() + Duration::from_millis(100)
            ),
            Err(CallError::TimedOut)
        );
        assert!(!link.lost());
        assert_eq!(link.call("x", json!({}), soon()), Ok(json!("fine")));
        // Closed: lost, and nothing more is sent.
        assert_eq!(
            link.call("close", json!({}), soon()),
            Err(CallError::Closed)
        );
        assert!(link.lost());
        while seen.recv_timeout(Duration::from_millis(200)).is_ok() {}
        for _ in 0..3 {
            assert_eq!(link.call("x", json!({}), soon()), Err(CallError::Closed));
        }
        assert!(
            seen.recv_timeout(Duration::from_millis(300)).is_err(),
            "sent after the end"
        );
        link.release();
        assert_eq!(link.call("x", json!({}), soon()), Ok(json!("fine")));
    }

    fn foreign(_: &Stream) -> io::Result<User> {
        // A uid and a SID that are nobody's here.
        Ok("4294967294".parse().unwrap())
    }

    fn unknown(_: &Stream) -> io::Result<User> {
        Err(io::Error::other("no peer"))
    }

    /// A server that is not us receives nothing: the check is before the first byte.
    #[test]
    fn a_foreign_server_is_refused_before_anything_is_sent() {
        let (_dir, socket, seen) = fake(|r| ok(r, json!("secret page text")));
        let peers: [PeerUser; 2] = [foreign, unknown];
        for peer in peers {
            let mut link = Link::with_peer(socket.clone(), peer, sock::us().ok());
            assert_eq!(
                link.call("page.text", json!({ "id": 1 }), soon()),
                Err(CallError::Foreign)
            );
        }
        assert!(
            seen.recv_timeout(Duration::from_millis(300)).is_err(),
            "a request reached the foreign server"
        );
        // The same server, read for real, is us.
        let mut link = Link::new(socket);
        assert_eq!(
            link.call("x", json!({}), soon()),
            Ok(json!("secret page text"))
        );
        let us = sock::us().unwrap();
        assert!(server_is_ours(&sock::us(), Some(&us)));
        assert!(!server_is_ours(
            &"4294967294".parse().map_err(io::Error::other),
            Some(&us)
        ));
        assert!(!server_is_ours(&Err(io::Error::other("x")), Some(&us)));
        assert!(!server_is_ours(&sock::us(), None));
    }
}
