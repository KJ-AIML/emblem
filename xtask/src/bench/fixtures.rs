//! The static fixture server of `demo-local`: `std::net::TcpListener` on `127.0.0.1:<random>`
//! (and `[::1]` on the same port when it is free, since `*.localhost` resolves to both), one
//! thread to accept and one per connection. Every request's path (with its query) is logged in
//! order, so a check can ask whether the browser asked for something, and how many times.
//!
//! Pages (`xtask/fixtures/*.html`): `/page-a.html`, `/page-b.html` (with `?pressure=N` it asks
//! for `/alive?tab=N` every 250 ms while its page runs), `/form.html`, `/long.html` (with
//! `?scroll=1` it scrolls itself) and `/ad-host.html`, whose scripts are `/first.js` (first-party), `http://ok.localhost:<port>/
//! control.js` (third-party, on no list) and `http://ads.localhost:<port>/ad.js` (third-party,
//! on the test Shield list). Any query is ignored for routing, so `/page-a.html?n=7` is page A.
//! Every answer is `Cache-Control: no-store` with `Connection: close`, so a reload is a request
//! the log sees.

use std::io::{self, BufRead as _, BufReader, Read as _, Write as _};
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::Duration;

/// The test Shield list's ad host (`EMBLEM_TEST_SHIELD_EXTRA`). The list format reads registrable
/// domains only, so a bare `localhost` is refused; `ads.localhost` is a domain under the
/// `localhost` suffix, and macOS resolves every `*.localhost` to the loopback addresses.
pub const AD_HOST: &str = "ads.localhost";
/// A third-party host on no list: its script must load, which shows that the ad host's would
/// have too.
pub const CONTROL_HOST: &str = "ok.localhost";

pub const PAGE_A: &str = "/page-a.html";
pub const PAGE_B: &str = "/page-b.html";
pub const FORM: &str = "/form.html";
pub const AD_PAGE: &str = "/ad-host.html";
pub const AD_SCRIPT: &str = "/ad.js";
pub const CONTROL_SCRIPT: &str = "/control.js";
pub const FIRST_PARTY_SCRIPT: &str = "/first.js";
/// What page B with `?pressure=N` asks for every 250 ms (`/alive?tab=N&t=...`).
pub const ALIVE: &str = "/alive";
/// A tall page; `?scroll=1` scrolls itself for 3 s.
pub const LONG: &str = "/long.html";

const PAGE_A_HTML: &str = include_str!("../../fixtures/page-a.html");
const PAGE_B_HTML: &str = include_str!("../../fixtures/page-b.html");
const FORM_HTML: &str = include_str!("../../fixtures/form.html");
const AD_HOST_HTML: &str = include_str!("../../fixtures/ad-host.html");
const LONG_HTML: &str = include_str!("../../fixtures/long.html");

/// The longest request head read.
const MAX_HEAD: usize = 64 * 1024;

/// A running server. Dropping it stops the accept threads.
pub struct Server {
    port: u16,
    log: Arc<Mutex<Vec<String>>>,
    stop: Arc<AtomicBool>,
    accepters: Vec<(SocketAddr, JoinHandle<()>)>,
}

impl Server {
    /// Binds `127.0.0.1:0` (and `[::1]` on the same port, if it is free) and starts serving.
    pub fn start() -> io::Result<Server> {
        let v4 = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let port = v4.local_addr()?.port();
        let mut listeners = vec![v4];
        // `ads.localhost` resolves to ::1 first; without a listener there WebKit falls back to
        // 127.0.0.1, so this is only a shortcut and not needed for the checks.
        if let Ok(v6) = TcpListener::bind((Ipv6Addr::LOCALHOST, port)) {
            listeners.push(v6);
        }
        let log = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let mut accepters = Vec::new();
        for listener in listeners {
            let addr = listener.local_addr()?;
            let (log, stop) = (log.clone(), stop.clone());
            let handle = std::thread::Builder::new()
                .name(format!("fixture-accept-{addr}"))
                .spawn(move || accept_loop(&listener, port, &log, &stop))?;
            accepters.push((addr, handle));
        }
        Ok(Server {
            port,
            log,
            stop,
            accepters,
        })
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    /// `http://127.0.0.1:<port><path>`.
    pub fn url(&self, path: &str) -> String {
        format!("http://127.0.0.1:{}{path}", self.port)
    }

    /// Every request path so far, in order.
    pub fn requests(&self) -> Vec<String> {
        self.log
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// How many requests had `needle` in their path (or query).
    pub fn count(&self, needle: &str) -> usize {
        self.requests()
            .iter()
            .filter(|p| p.contains(needle))
            .count()
    }

    /// Was `path` (the part before any `?`) asked for?
    pub fn saw_path(&self, path: &str) -> bool {
        self.requests().iter().any(|p| route(p) == path)
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        for (addr, handle) in self.accepters.drain(..) {
            // Wake the blocked `accept` so it sees the flag.
            let _woken = TcpStream::connect_timeout(&addr, Duration::from_millis(200));
            let _joined = handle.join();
        }
    }
}

fn accept_loop(
    listener: &TcpListener,
    port: u16,
    log: &Arc<Mutex<Vec<String>>>,
    stop: &AtomicBool,
) {
    for stream in listener.incoming() {
        if stop.load(Ordering::SeqCst) {
            break;
        }
        let Ok(stream) = stream else { continue };
        let log = log.clone();
        // A connection that cannot get a thread is dropped: the browser sees a reset.
        let _spawned = std::thread::Builder::new()
            .name("fixture-conn".to_owned())
            .spawn(move || {
                let _served = serve(stream, port, &log);
            });
    }
}

/// The path without its query.
fn route(path: &str) -> &str {
    path.split('?').next().unwrap_or(path)
}

/// Reads one request head, logs its path and answers it.
fn serve(stream: TcpStream, port: u16, log: &Mutex<Vec<String>>) -> io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    let mut reader = BufReader::new(
        stream
            .try_clone()?
            .take(u64::try_from(MAX_HEAD).unwrap_or(0)),
    );
    let mut request_line = String::new();
    reader.read_line(&mut request_line)?;
    // The rest of the head, up to the blank line.
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 || line == "\r\n" || line == "\n" {
            break;
        }
    }
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let path = parts.next().unwrap_or("").to_owned();
    log.lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push(path.clone());
    let (status, kind, body) = if method == "GET" || method == "HEAD" {
        answer(&path, port)
    } else {
        (
            "405 Method Not Allowed",
            "text/plain",
            "GET only\n".to_owned(),
        )
    };
    let mut out = stream;
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {kind}; charset=utf-8\r\nContent-Length: {}\r\n\
         Cache-Control: no-store\r\nConnection: close\r\n\r\n",
        body.len()
    );
    out.write_all(head.as_bytes())?;
    if method != "HEAD" {
        out.write_all(body.as_bytes())?;
    }
    out.flush()
}

/// What the server answers for `path`: status, content type, body.
fn answer(path: &str, port: u16) -> (&'static str, &'static str, String) {
    let ok = |kind, body: &str| ("200 OK", kind, body.replace("{{PORT}}", &port.to_string()));
    match route(path) {
        PAGE_A => ok("text/html", PAGE_A_HTML),
        PAGE_B => ok("text/html", PAGE_B_HTML),
        FORM => ok("text/html", FORM_HTML),
        AD_PAGE => ok("text/html", AD_HOST_HTML),
        LONG => ok("text/html", LONG_HTML),
        ALIVE => ("204 No Content", "text/plain", String::new()),
        FIRST_PARTY_SCRIPT => ok("text/javascript", "document.title += ' (first)';\n"),
        CONTROL_SCRIPT => ok("text/javascript", "window.controlLoaded = true;\n"),
        AD_SCRIPT => ok(
            "text/javascript",
            "document.getElementById('ad').textContent = 'AD LOADED';\n",
        ),
        "/favicon.ico" => ("404 Not Found", "text/plain", String::new()),
        _ => ("404 Not Found", "text/plain", "not a fixture\n".to_owned()),
    }
}

/// A plain GET over HTTP/1.1, for tests: the status line and the body.
#[cfg(test)]
pub fn get(port: u16, path: &str) -> io::Result<(String, String)> {
    let mut s = TcpStream::connect((Ipv4Addr::LOCALHOST, port))?;
    write!(s, "GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n")?;
    let mut text = String::new();
    s.read_to_string(&mut text)?;
    let status = text.lines().next().unwrap_or("").to_owned();
    let body = text.split("\r\n\r\n").nth(1).unwrap_or("").to_owned();
    Ok((status, body))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixture_server_logs_requests() {
        let server = Server::start().unwrap();
        let port = server.port();
        let (status, body) = get(port, "/page-a.html?n=7").unwrap();
        assert_eq!(status, "HTTP/1.1 200 OK");
        assert!(body.contains("Fixture page A"), "{body}");
        let (_, ad) = get(port, AD_PAGE).unwrap();
        assert!(
            ad.contains(&format!("http://ads.localhost:{port}/ad.js")),
            "{ad}"
        );
        assert!(ad.contains(&format!("http://ok.localhost:{port}/control.js")));
        assert!(!ad.contains("{{PORT}}"));
        let (b, body) = get(port, "/page-b.html?pressure=2").unwrap();
        assert_eq!(b, "HTTP/1.1 200 OK");
        assert!(body.contains("\"/alive?tab=\""), "{body}");
        let (alive, _) = get(port, "/alive?tab=2&t=1").unwrap();
        assert_eq!(alive, "HTTP/1.1 204 No Content");
        let (long, body) = get(port, "/long.html?scroll=1").unwrap();
        assert_eq!(long, "HTTP/1.1 200 OK");
        assert!(body.contains("Paragraph 200"));
        let (missing, _) = get(port, "/nope").unwrap();
        assert_eq!(missing, "HTTP/1.1 404 Not Found");
        assert_eq!(
            server.requests(),
            [
                "/page-a.html?n=7",
                AD_PAGE,
                "/page-b.html?pressure=2",
                "/alive?tab=2&t=1",
                "/long.html?scroll=1",
                "/nope"
            ]
        );
        assert_eq!(server.count("n=7"), 1);
        assert!(server.saw_path(PAGE_A));
        assert!(!server.saw_path(AD_SCRIPT));
        assert_eq!(
            server.url(PAGE_B),
            format!("http://127.0.0.1:{port}/page-b.html")
        );
        drop(server);
        // Stopped: nothing listens on the port any more.
        assert!(TcpStream::connect((Ipv4Addr::LOCALHOST, port)).is_err());
    }
}
