//! `NetWorker` against local fixture servers only (a `TcpListener` on 127.0.0.1): no test here
//! touches the network outside this machine.

use std::error::Error;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use emblem_net::{NetDone, NetError, NetRequest, NetWorker, Purpose};
use emblem_primitives::SiteUrl;

type Res<T> = Result<T, Box<dyn Error>>;

const ACCEPT: &[&str] = &["image/png", "image/x-icon"];
/// The user agent the worker is given, as the app gives it Safari's.
const UA: &str = "Mozilla/5.0 (Macintosh) Test/1.0";

/// A fixture server: answers each request with `respond(path, port)` (the whole HTTP response)
/// and keeps the text of every request it got.
struct Fixture {
    port: u16,
    seen: Arc<Mutex<Vec<String>>>,
}

impl Fixture {
    fn start(respond: fn(&str, u16) -> Vec<u8>) -> Res<Fixture> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let port = listener.local_addr()?.port();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&seen);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { return };
                let Some(request) = read_request(&mut stream) else {
                    continue;
                };
                let path = request.split_whitespace().nth(1).unwrap_or("/").to_owned();
                if let Ok(mut log) = log.lock() {
                    log.push(request);
                }
                let _ = stream.write_all(&respond(&path, port));
            }
        });
        Ok(Fixture { port, seen })
    }

    fn url(&self, host: &str, path: &str) -> Res<SiteUrl> {
        Ok(SiteUrl::parse(&format!(
            "http://{host}:{}{path}",
            self.port
        ))?)
    }

    fn requests(&self) -> Vec<String> {
        self.seen.lock().map(|s| s.clone()).unwrap_or_default()
    }
}

/// The request head (up to the blank line).
fn read_request(stream: &mut TcpStream) -> Option<String> {
    stream.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
    let mut head = Vec::new();
    let mut byte = [0_u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        if stream.read(&mut byte).ok()? == 0 {
            return None;
        }
        head.push(byte[0]);
    }
    String::from_utf8(head).ok()
}

fn response(status: &str, headers: &[(&str, String)], body: &[u8]) -> Vec<u8> {
    let mut out = format!(
        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n",
        body.len()
    );
    for (name, value) in headers {
        out.push_str(&format!("{name}: {value}\r\n"));
    }
    out.push_str("\r\n");
    let mut out = out.into_bytes();
    out.extend_from_slice(body);
    out
}

/// A worker whose answers come out of the returned channel.
fn worker() -> (NetWorker, Receiver<NetDone>) {
    let (tx, rx) = channel();
    let w = NetWorker::spawn(UA.to_owned(), move |done| {
        let _ = tx.send(done);
    });
    (w, rx)
}

/// The icon purpose of a page on the fixture's own address (`127.0.0.1`, as the test worlds and
/// the bench fixtures have it), which declared `declared`.
fn favicon(declared: &[&SiteUrl]) -> Res<Purpose> {
    Ok(Purpose::Favicon {
        page: SiteUrl::parse("http://127.0.0.1/")?,
        page_declared: declared.iter().map(|u| (*u).clone()).collect(),
    })
}

fn get(
    w: &NetWorker,
    rx: &Receiver<NetDone>,
    purpose: Purpose,
    url: SiteUrl,
    max: usize,
) -> Res<NetDone> {
    w.fetch(NetRequest {
        id: 7,
        purpose,
        url,
        max_bytes: max,
        accept: ACCEPT,
    });
    Ok(rx.recv_timeout(Duration::from_secs(20))?)
}

fn routes(path: &str, port: u16) -> Vec<u8> {
    match path {
        "/icon.png" => response(
            "200 OK",
            &[("Content-Type", "image/png".to_owned())],
            b"PNGBYTES",
        ),
        // To another host: `localhost` is not `127.0.0.1`, even on the same port.
        "/away" => response(
            "302 Found",
            &[("Location", format!("http://localhost:{port}/icon.png"))],
            b"",
        ),
        "/same" => response("301 Moved", &[("Location", "/icon.png".to_owned())], b""),
        "/big" => response("200 OK", &[], &[b'x'; 1000]),
        "/loop" => response("302 Found", &[("Location", "/loop".to_owned())], b""),
        _ => response("404 Not Found", &[], b"nope"),
    }
}

#[test]
fn fetch_refuses_cross_host_redirect() -> Res<()> {
    let server = Fixture::start(routes)?;
    let (w, rx) = worker();
    let away = server.url("127.0.0.1", "/away")?;
    let done = get(&w, &rx, favicon(&[&away])?, away, 64 * 1024)?;
    assert_eq!(done.id, 7);
    assert_eq!(done.result, Err(NetError::Denied));
    assert_eq!(
        done.result.unwrap_err().code(),
        emblem_primitives::ErrorCode::EgressDenied
    );
    // The first request went out; the redirect's target was never asked for.
    let seen = server.requests();
    assert_eq!(seen.len(), 1, "{seen:?}");
    assert!(seen[0].starts_with("GET /away "), "{seen:?}");
    Ok(())
}

#[test]
fn a_same_host_redirect_is_followed_and_the_body_comes_back() -> Res<()> {
    let server = Fixture::start(routes)?;
    let (w, rx) = worker();
    let same = server.url("127.0.0.1", "/same")?;
    let done = get(&w, &rx, favicon(&[&same])?, same, 64 * 1024)?;
    assert_eq!(done.result, Ok(b"PNGBYTES".to_vec()));
    let seen = server.requests();
    assert_eq!(seen.len(), 2, "{seen:?}");
    // No cookie, the media types asked for, our name.
    for request in &seen {
        let lower = request.to_ascii_lowercase();
        assert!(!lower.contains("\r\ncookie:"), "{request}");
        assert!(
            lower.contains("\r\naccept: image/png, image/x-icon\r\n"),
            "{request}"
        );
        // The user agent it was given (the app gives it the pages' own), no name of its own.
        assert!(
            request.contains(&format!("\r\nuser-agent: {UA}\r\n"))
                || request.contains(&format!("\r\nUser-Agent: {UA}\r\n")),
            "{request}"
        );
    }
    Ok(())
}

#[test]
fn an_undeclared_url_opens_no_connection() -> Res<()> {
    let server = Fixture::start(routes)?;
    let (w, rx) = worker();
    let declared = server.url("127.0.0.1", "/icon.png")?;
    let other = server.url("127.0.0.1", "/big")?;
    let done = get(&w, &rx, favicon(&[&declared])?, other, 64 * 1024)?;
    assert_eq!(done.result, Err(NetError::Denied));
    assert!(server.requests().is_empty());
    Ok(())
}

/// NET-5 on a real socket: a page that cannot have this icon opens no connection for it. The fixture
/// is on `127.0.0.1` over plain http.
#[test]
fn an_icon_the_page_may_not_have_opens_no_connection() -> Res<()> {
    let server = Fixture::start(routes)?;
    let (w, rx) = worker();
    let icon = server.url("127.0.0.1", "/icon.png")?;
    for page in [
        // Mixed content: an https page and a plain-http icon.
        "https://page.test/",
        "https://127.0.0.1/",
        // A public page and an address of this machine, over http, declared by the page.
        "http://page.test/",
        // A page on another kind of address.
        "http://192.168.0.9/",
    ] {
        let purpose = Purpose::Favicon {
            page: SiteUrl::parse(page)?,
            page_declared: vec![icon.clone()],
        };
        let done = get(&w, &rx, purpose, icon.clone(), 64 * 1024)?;
        assert_eq!(done.result, Err(NetError::Denied), "{page}");
    }
    assert!(server.requests().is_empty(), "{:?}", server.requests());
    // The page on the fixture's own address gets it.
    let done = get(&w, &rx, favicon(&[&icon])?, icon, 64 * 1024)?;
    assert_eq!(done.result, Ok(b"PNGBYTES".to_vec()));
    assert_eq!(server.requests().len(), 1);
    Ok(())
}

#[test]
fn a_body_past_max_bytes_fails_and_errors_are_reported() -> Res<()> {
    let server = Fixture::start(routes)?;
    let (w, rx) = worker();
    let big = server.url("127.0.0.1", "/big")?;
    let done = get(&w, &rx, favicon(&[&big])?, big.clone(), 999)?;
    assert_eq!(done.result, Err(NetError::TooLarge));
    let done = get(&w, &rx, favicon(&[&big])?, big, 1000)?;
    assert_eq!(done.result.map(|b| b.len()), Ok(1000));
    let missing = server.url("127.0.0.1", "/missing")?;
    let done = get(&w, &rx, favicon(&[&missing])?, missing, 1000)?;
    assert_eq!(done.result, Err(NetError::Status(404)));
    let looping = server.url("127.0.0.1", "/loop")?;
    let done = get(&w, &rx, favicon(&[&looping])?, looping, 1000)?;
    assert_eq!(done.result, Err(NetError::TooManyRedirects));
    // Nothing listens there any more: a failure, not a hang.
    let closed = {
        let l = TcpListener::bind("127.0.0.1:0")?;
        SiteUrl::parse(&format!("http://127.0.0.1:{}/", l.local_addr()?.port()))?
    };
    let done = get(&w, &rx, favicon(&[&closed])?, closed, 1000)?;
    assert!(matches!(done.result, Err(NetError::Failed(_))), "{done:?}");
    Ok(())
}

#[test]
fn requests_run_side_by_side() -> Res<()> {
    let server = Fixture::start(routes)?;
    let (w, rx) = worker();
    let url = server.url("127.0.0.1", "/icon.png")?;
    for id in 0..8 {
        w.fetch(NetRequest {
            id,
            purpose: favicon(&[&url])?,
            url: url.clone(),
            max_bytes: 1024,
            accept: ACCEPT,
        });
    }
    let mut ids: Vec<u64> = (0..8)
        .map(|_| rx.recv_timeout(Duration::from_secs(20)).map(|d| d.id))
        .collect::<Result<_, _>>()?;
    ids.sort_unstable();
    assert_eq!(ids, (0..8).collect::<Vec<_>>());
    Ok(())
}

/// A fixture that holds every connection `hold` before it answers, and keeps the most it had
/// open at once.
fn holding_server(hold: Duration) -> Res<(u16, Arc<std::sync::atomic::AtomicUsize>)> {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let port = listener.local_addr()?.port();
    let open = Arc::new(AtomicUsize::new(0));
    let most = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&most);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            let (open, most) = (Arc::clone(&open), Arc::clone(&most));
            std::thread::spawn(move || {
                if read_request(&mut stream).is_none() {
                    return;
                }
                let now = open.fetch_add(1, Ordering::SeqCst) + 1;
                most.fetch_max(now, Ordering::SeqCst);
                std::thread::sleep(hold);
                open.fetch_sub(1, Ordering::SeqCst);
                let _ = stream.write_all(&response("200 OK", &[], b"ok"));
            });
        }
    });
    Ok((port, seen))
}

#[test]
fn at_most_max_concurrent_requests_are_open_at_once() -> Res<()> {
    use std::sync::atomic::Ordering;
    let (port, most) = holding_server(Duration::from_millis(400))?;
    let (w, rx) = worker();
    let url = SiteUrl::parse(&format!("http://127.0.0.1:{port}/held"))?;
    for id in 0..12 {
        w.fetch(NetRequest {
            id,
            purpose: favicon(&[&url])?,
            url: url.clone(),
            max_bytes: 1024,
            accept: ACCEPT,
        });
    }
    for _ in 0..12 {
        let done = rx.recv_timeout(Duration::from_secs(20))?;
        assert_eq!(done.result, Ok(b"ok".to_vec()));
    }
    let most = most.load(Ordering::SeqCst);
    assert_eq!(most, emblem_net::MAX_CONCURRENT, "{most} open at once");
    Ok(())
}
