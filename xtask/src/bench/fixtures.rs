//! The static fixture server of `demo-local`: `std::net::TcpListener` on `127.0.0.1:<random>`
//! (and `[::1]` on the same port when it is free, since `*.localhost` resolves to both), one
//! thread to accept and one per connection. Every request's path (with its query) is logged in
//! order, so a check can ask whether the browser asked for something, and how many times.
//!
//! Pages (`xtask/fixtures/*.html`): `/page-a.html`, `/page-b.html` (with `?pressure=N` it asks
//! for `/alive?tab=N` every 250 ms while its page runs), `/form.html`, `/long.html` (with
//! `?scroll=1` it scrolls itself) and `/ad-host.html`, whose scripts are `/first.js` (first-party), `http://ok.localhost:<port>/
//! control.js` (third-party, on no list) and `http://ads.localhost:<port>/ad.js` (third-party,
//! on the test Shield list). For `cargo xtask bench daily`: `/popup.html`, `/download.html`,
//! `/dialog.html`, `/find.html`, `/article.html`, the attachment `/file.bin` and the icon
//! `/icon.png` (see the constants). Any query is ignored for routing, so `/page-a.html?n=7` is
//! page A.
//! Every answer is `Cache-Control: no-store` with `Connection: close`, so a reload is a request
//! the log sees.

use std::io::{self, BufRead as _, BufReader, Read as _, Write as _};
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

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

// The pages of `cargo xtask bench daily` (see `daily`):
/// A `target=_blank` link, and with `?mode=onload` a `window.open` on load. A change of the
/// fragment to `#go-N` makes the page click its own link.
pub const POPUP: &str = "/popup.html";
/// A download link; `?auto=1` starts the download by itself, without a click. `#go-N` clicks it.
pub const DOWNLOAD_PAGE: &str = "/download.html";
/// A page that raises an `alert` as soon as it has loaded (it tells `/alive?dialog=before` and,
/// once the alert is answered, `/alive?dialog=after`).
pub const DIALOG: &str = "/dialog.html";
/// Seventeen lines with one `FIND_QUERY` each, in plain text.
pub const FIND: &str = "/find.html";
/// An article that declares `/icon.png` as its icon.
pub const ARTICLE: &str = "/article.html";
/// What `DOWNLOAD_PAGE` links to: an attachment named `DOWNLOAD_NAME`.
pub const FILE: &str = "/file.bin";
/// The icon `ARTICLE` declares: a 32 x 32 PNG.
pub const ICON: &str = "/icon.png";
/// The file name the server gives the download (`Content-Disposition`).
pub const DOWNLOAD_NAME: &str = "daily-report.txt";
/// The bytes of the download.
pub const DOWNLOAD_BODY: &str = "Emblem daily acceptance: the report the fixture server sends.\n";
/// What `FIND` is searched for, and how many matches it has.
pub const FIND_QUERY: &str = "needle";
pub const FIND_MATCHES: usize = 17;

const PAGE_A_HTML: &str = include_str!("../../fixtures/page-a.html");
/// Page A's text, for a test that it keeps `?store=` in `localStorage` (demo-local check 5).
#[cfg(test)]
pub const PAGE_A_STORES: &str = PAGE_A_HTML;
const PAGE_B_HTML: &str = include_str!("../../fixtures/page-b.html");
const FORM_HTML: &str = include_str!("../../fixtures/form.html");
const AD_HOST_HTML: &str = include_str!("../../fixtures/ad-host.html");
const LONG_HTML: &str = include_str!("../../fixtures/long.html");
const POPUP_HTML: &str = include_str!("../../fixtures/popup.html");
const DOWNLOAD_HTML: &str = include_str!("../../fixtures/download.html");
const DIALOG_HTML: &str = include_str!("../../fixtures/dialog.html");
const FIND_HTML: &str = include_str!("../../fixtures/find.html");
const ARTICLE_HTML: &str = include_str!("../../fixtures/article.html");

/// The longest request head read.
const MAX_HEAD: usize = 64 * 1024;

/// A running server. Dropping it stops the accept threads.
pub struct Server {
    port: u16,
    log: Arc<Mutex<Vec<(Instant, String)>>>,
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
        self.requests_timed().into_iter().map(|(_, p)| p).collect()
    }

    /// Every request so far, in order, with the moment the server had read its head (what a check
    /// that asks "how long after X did the page still ask?" reads).
    pub fn requests_timed(&self) -> Vec<(Instant, String)> {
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
    log: &Arc<Mutex<Vec<(Instant, String)>>>,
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
fn serve(stream: TcpStream, port: u16, log: &Mutex<Vec<(Instant, String)>>) -> io::Result<()> {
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
        .push((Instant::now(), path.clone()));
    let reply = if method == "GET" || method == "HEAD" {
        answer(&path, port)
    } else {
        Reply::text("405 Method Not Allowed", "text/plain", "GET only\n")
    };
    let mut out = stream;
    // Text is UTF-8; a file is whatever it is.
    let charset = if reply.kind.starts_with("text/") {
        "; charset=utf-8"
    } else {
        ""
    };
    let head = format!(
        "HTTP/1.1 {}\r\nContent-Type: {}{charset}\r\nContent-Length: {}\r\n{}\
         Cache-Control: no-store\r\nConnection: close\r\n\r\n",
        reply.status,
        reply.kind,
        reply.body.len(),
        reply.extra
    );
    out.write_all(head.as_bytes())?;
    if method != "HEAD" {
        out.write_all(&reply.body)?;
    }
    out.flush()
}

/// One answer: status, content type, extra header lines (each ends with CRLF) and the body.
struct Reply {
    status: &'static str,
    kind: &'static str,
    extra: &'static str,
    body: Vec<u8>,
}

impl Reply {
    fn text(status: &'static str, kind: &'static str, body: &str) -> Reply {
        Reply {
            status,
            kind,
            extra: "",
            body: body.as_bytes().to_vec(),
        }
    }
}

/// The icon `ARTICLE` declares: a solid 32 x 32 PNG, drawn when asked for (the `image` crate the
/// icon task already uses), so no binary file is kept in the repo. Empty if it cannot be encoded.
fn icon_png() -> Vec<u8> {
    let img = image::RgbaImage::from_pixel(32, 32, image::Rgba([0x2b, 0x6c, 0xb0, 0xff]));
    let mut out = std::io::Cursor::new(Vec::new());
    match img.write_to(&mut out, image::ImageFormat::Png) {
        Ok(()) => out.into_inner(),
        Err(_) => Vec::new(),
    }
}

/// What the server answers for `path`.
fn answer(path: &str, port: u16) -> Reply {
    let ok = |kind, body: &str| {
        Reply::text("200 OK", kind, &body.replace("{{PORT}}", &port.to_string()))
    };
    match route(path) {
        PAGE_A => ok("text/html", PAGE_A_HTML),
        PAGE_B => ok("text/html", PAGE_B_HTML),
        FORM => ok("text/html", FORM_HTML),
        AD_PAGE => ok("text/html", AD_HOST_HTML),
        LONG => ok("text/html", LONG_HTML),
        POPUP => ok("text/html", POPUP_HTML),
        DOWNLOAD_PAGE => ok("text/html", DOWNLOAD_HTML),
        DIALOG => ok("text/html", DIALOG_HTML),
        FIND => ok("text/html", FIND_HTML),
        ARTICLE => ok("text/html", ARTICLE_HTML),
        FILE => Reply {
            status: "200 OK",
            kind: "application/octet-stream",
            extra: "Content-Disposition: attachment; filename=\"daily-report.txt\"\r\n",
            body: DOWNLOAD_BODY.as_bytes().to_vec(),
        },
        ICON => Reply {
            status: "200 OK",
            kind: "image/png",
            extra: "",
            body: icon_png(),
        },
        ALIVE => Reply::text("204 No Content", "text/plain", ""),
        FIRST_PARTY_SCRIPT => ok("text/javascript", "document.title += ' (first)';\n"),
        CONTROL_SCRIPT => ok("text/javascript", "window.controlLoaded = true;\n"),
        AD_SCRIPT => ok(
            "text/javascript",
            "document.getElementById('ad').textContent = 'AD LOADED';\n",
        ),
        "/favicon.ico" => Reply::text("404 Not Found", "text/plain", ""),
        _ => Reply::text("404 Not Found", "text/plain", "not a fixture\n"),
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

/// A plain GET like `get`, for any body: the head (status line and headers) as text and the body's
/// bytes.
#[cfg(test)]
pub fn get_raw(port: u16, path: &str) -> io::Result<(String, Vec<u8>)> {
    let mut s = TcpStream::connect((Ipv4Addr::LOCALHOST, port))?;
    write!(s, "GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n")?;
    let mut bytes = Vec::new();
    s.read_to_end(&mut bytes)?;
    let split = bytes
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .unwrap_or(bytes.len());
    let head = String::from_utf8_lossy(bytes.get(..split).unwrap_or(&[])).into_owned();
    let body = bytes.get(split + 4..).unwrap_or(&[]).to_vec();
    Ok((head, body))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// How many times `needle` (lower case) is in `text`, whatever the case.
    fn count_ci(text: &str, needle: &str) -> usize {
        text.to_lowercase().matches(needle).count()
    }

    /// Every page and file `cargo xtask bench daily` asks the server for is served, with the
    /// content type and the bytes the checks rely on, and none of them needs the network.
    #[test]
    fn fixtures_served() {
        let server = Server::start().unwrap();
        let port = server.port();
        let html = "Content-Type: text/html; charset=utf-8";
        // (path, text the page must hold)
        let pages: [(&str, &[&str]); 5] = [
            (POPUP, &["target=\"_blank\"", "window.open", "hashchange"]),
            (DOWNLOAD_PAGE, &["href=\"/file.bin\"", "auto", "hashchange"]),
            (
                DIALOG,
                &["alert(", "/alive?dialog=before", "/alive?dialog=after"],
            ),
            (FIND, &["Fixture find page"]),
            (
                ARTICLE,
                &[
                    "Daily Article Fixture",
                    "rel=\"icon\"",
                    "href=\"/icon.png\"",
                ],
            ),
        ];
        for (path, holds) in pages {
            let (head, body) = get_raw(port, &format!("{path}?x=1")).unwrap();
            assert!(head.starts_with("HTTP/1.1 200 OK"), "{path}: {head}");
            assert!(head.contains(html), "{path}: {head}");
            let text = String::from_utf8(body).unwrap();
            for needle in holds {
                assert!(text.contains(needle), "{path} lacks {needle}: {text}");
            }
            // Loopback only: no page names a host of its own, and the port is the server's.
            for scheme in ["http://", "https://", "src=\"//", "href=\"//"] {
                assert!(
                    !text.contains(scheme),
                    "{path} reaches out ({scheme}): {text}"
                );
            }
            assert!(!text.contains("{{PORT}}"), "{path}");
        }

        // The find page: exactly 17 matches of the query, in plain text (the whole file counts
        // them, so no markup, attribute or script can make the number depend on the engine).
        let (_, body) = get_raw(port, FIND).unwrap();
        let text = String::from_utf8(body).unwrap();
        assert_eq!(count_ci(&text, FIND_QUERY), FIND_MATCHES, "{text}");
        assert_eq!(FIND_MATCHES, 17);
        let lines: Vec<&str> = text
            .lines()
            .filter(|l| l.to_lowercase().contains(FIND_QUERY))
            .collect();
        assert_eq!(lines.len(), FIND_MATCHES);
        for line in lines {
            // One match per line, in a paragraph's own text: nothing between the word and its
            // paragraph but plain words.
            assert!(
                line.starts_with("<p>Line ") && line.ends_with("</p>"),
                "{line}"
            );
            let inner = line.trim_start_matches("<p>").trim_end_matches("</p>");
            assert!(!inner.contains('<') && !inner.contains('&'), "{line}");
        }

        // The download: an attachment with a name of its own, and the bytes the check compares.
        let (head, body) = get_raw(port, FILE).unwrap();
        assert!(head.starts_with("HTTP/1.1 200 OK"), "{head}");
        assert!(
            head.contains("Content-Type: application/octet-stream"),
            "{head}"
        );
        assert!(
            head.contains(&format!(
                "Content-Disposition: attachment; filename=\"{DOWNLOAD_NAME}\""
            )),
            "{head}"
        );
        assert_eq!(body, DOWNLOAD_BODY.as_bytes());

        // The icon: a PNG the browser keeps (at most 64 KiB, at most 256 px, 32 px or more so
        // it is the preferred one).
        let (head, body) = get_raw(port, ICON).unwrap();
        assert!(head.starts_with("HTTP/1.1 200 OK"), "{head}");
        assert!(head.contains("Content-Type: image/png"), "{head}");
        assert!(!head.contains("charset"), "{head}");
        assert!(body.starts_with(&[0x89, b'P', b'N', b'G']), "not a PNG");
        assert!(body.len() <= 64 * 1024, "{} bytes", body.len());
        let img = image::load_from_memory(&body).unwrap();
        assert!((32..=256).contains(&img.width()) && img.width() == img.height());
        // HEAD answers the same head without the body.
        let (head, none) = {
            let mut s = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
            write!(s, "HEAD {ICON} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n").unwrap();
            let mut text = Vec::new();
            s.read_to_end(&mut text).unwrap();
            let text = String::from_utf8_lossy(&text).into_owned();
            let (h, b) = text.split_once("\r\n\r\n").unwrap();
            (h.to_owned(), b.to_owned())
        };
        assert!(
            head.contains(&format!("Content-Length: {}", body.len())),
            "{head}"
        );
        assert!(none.is_empty());

        // The page's own `/favicon.ico` stays a 404, so a page that declares no icon has none.
        let (head, _) = get_raw(port, "/favicon.ico").unwrap();
        assert!(head.starts_with("HTTP/1.1 404"), "{head}");
        // Every request was logged, with its query.
        assert!(server.saw_path(POPUP) && server.saw_path(FILE) && server.saw_path(ICON));
        assert_eq!(server.count("x=1"), 5);
    }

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
        // Stopped: the port no longer answers.
        assert!(no_longer_answers(port));
    }

    /// How long a stopped server's port gets to answer: a server that is gone answers nothing, so
    /// this only bounds the wait for a listener nobody serves.
    const STOPPED_WAIT: Duration = Duration::from_millis(400);
    /// How long a live server gets to answer in the positive control. An answer arrives as soon
    /// as it is written (the read returns then), so this is only the room a loaded machine needs.
    const LIVE_WAIT: Duration = Duration::from_secs(10);

    /// Does `port` answer a request within `wait`? A connection that is refused, reset, or that
    /// stays silent does not; HTTP bytes back do.
    fn answers_within(port: u16, wait: Duration) -> bool {
        let Ok(mut s) = TcpStream::connect((Ipv4Addr::LOCALHOST, port)) else {
            return false;
        };
        let _timeout = s.set_read_timeout(Some(wait));
        if write!(s, "GET {PAGE_A} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n").is_err() {
            return false;
        }
        let mut head = [0_u8; 8];
        matches!(s.read(&mut head), Ok(n) if n > 0)
    }

    /// Does nothing answer a request on `port`? A refused connection is the usual proof, but not
    /// the only one: a child process that another test spawned while the server was binding can
    /// hold a copy of the listening socket (macOS std sets close-on-exec after `socket()`, not
    /// with it), and the kernel then completes connections nobody accepts. So a connection that is
    /// made is asked something, and what counts is that no HTTP answer comes back.
    fn no_longer_answers(port: u16) -> bool {
        !answers_within(port, STOPPED_WAIT)
    }

    /// `no_longer_answers` tells a server that answers from one that does not, and from a
    /// listener that nobody serves (what a child process's inherited copy of a closed server's
    /// socket is): only the first is an answer.
    #[test]
    fn a_port_that_answers_is_told_from_one_that_does_not() {
        let server = Server::start().unwrap();
        let port = server.port();
        // The positive control waits long: a slow answer under load is still an answer.
        assert!(answers_within(port, LIVE_WAIT));
        drop(server);
        // A listener that takes connections into its backlog and never serves them: they connect,
        // nothing answers. (A port with no listener at all is the refused connection above.)
        let idle = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let idle_port = idle.local_addr().unwrap().port();
        assert!(TcpStream::connect((Ipv4Addr::LOCALHOST, idle_port)).is_ok());
        assert!(no_longer_answers(idle_port));
    }
}
