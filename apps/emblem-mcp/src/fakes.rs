//! A fake Emblem for the tests: a real `UnixListener` on a path in a fresh folder that speaks the
//! script socket's wire (`{"id", "cmd", "params"}` in, `{"id", "ok"}` or `{"id", "err"}` out).

use std::io::{BufRead as _, BufReader, Write as _};
use std::os::unix::net::UnixListener;
use std::path::PathBuf;
use std::sync::mpsc;

use serde_json::{Value, json};

/// What the fake server does with one request.
pub enum Reply {
    /// Send this text and a newline.
    Line(String),
    /// Send these bytes as they are.
    Raw(Vec<u8>),
    /// Send part of an answer, then close.
    HalfThenClose(String),
    /// Close without a word.
    Close,
    /// Say nothing and keep the connection open.
    Silence,
}

/// A fake Emblem on a socket in a fresh folder: for each request line it calls `answer`,
/// records the line, and does what is said.
pub fn fake(
    answer: impl Fn(&Value) -> Reply + Send + 'static,
) -> (tempfile::TempDir, PathBuf, mpsc::Receiver<Value>) {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("script.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    let (seen, requests) = mpsc::channel();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(stream) = stream else { return };
            let Ok(mut writer) = stream.try_clone() else {
                return;
            };
            let mut reader = BufReader::new(stream);
            let mut text = String::new();
            loop {
                text.clear();
                match reader.read_line(&mut text) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
                let Ok(request) = serde_json::from_str::<Value>(&text) else {
                    break;
                };
                let reply = answer(&request);
                let _ = seen.send(request);
                match reply {
                    Reply::Line(line) => {
                        if writeln!(writer, "{line}").is_err() {
                            break;
                        }
                    }
                    Reply::Raw(bytes) => {
                        if writer.write_all(&bytes).is_err() {
                            break;
                        }
                    }
                    Reply::HalfThenClose(part) => {
                        let _ = writer.write_all(part.as_bytes());
                        break;
                    }
                    Reply::Close => break,
                    Reply::Silence => {}
                }
            }
        }
    });
    (dir, socket, requests)
}

/// The reply `{"id": <the request's>, "ok": ok}` as a line.
pub fn ok(request: &Value, ok: Value) -> Reply {
    Reply::Line(json!({ "id": request["id"], "ok": ok }).to_string())
}

pub fn err(request: &Value, code: &str, message: &str) -> Reply {
    Reply::Line(
        json!({ "id": request["id"], "err": { "code": code, "message": message } }).to_string(),
    )
}
