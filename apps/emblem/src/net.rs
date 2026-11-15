//! The app's network bridge (R2): the `NetWorker` the app owns, and the way its answers come back.
//!
//! - `Effect::FetchIcon` (collected by `AppWeb`) becomes one `emblem-net` request with the purpose
//!   `Favicon { page, page_declared }`: the net crate refuses any URL the page did not declare, a
//!   plain-http icon for an https page, and a loopback, private or link-local address for a page
//!   that is not on one (`EgressDenied`), before any connection. `page` is the site of the key.
//! - The answer is read on the worker's thread: `icons::accept` keeps a PNG or an ICO (as a PNG)
//!   within the limits, and `WebEvent::IconFetched { key, png }` goes into the same queue as
//!   WebKit's events (`send`), which the browser's task hands to the engine. Nothing polls: an
//!   idle bridge is threads asleep in a blocking receive.
//! - A site is asked once at a time (a second `FetchIcon` while one is in flight is dropped).
//!   An address that gave nothing is not asked again this run, and a site is not asked again once
//!   `MAX_TRIES_PER_SITE` (3) of its addresses did (Task 17: before, the first failure was the
//!   site's last, so a first page without an icon kept every later page of the site from getting
//!   one until a restart). At most `MAX_FAILED` sites are remembered.
//! - The updater's two effects (`UpdateRequest`, from `Effect::UpdateFetchFeed` and
//!   `Effect::UpdateStage`) run as jobs on the same pool (`NetWorker::run`, so no thread of their
//!   own and none kept between checks), under `Purpose::Update` (`updater`): each answers with a
//!   `WebEvent` through the same queue. With no updater configured (`with_updates(None)`: this
//!   build, or a world with no feed) a request is answered at once as `UpdateFailure::Off`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use emblem_domain::update::UpdateFailure;
use emblem_domain::{IconKey, icons};
use emblem_engine::WebEvent;
use emblem_net::{NetDone, NetRequest, NetWorker, Purpose};
use emblem_primitives::SiteUrl;

use crate::updater::{self, Runtime};
use crate::wiring::UpdateRequest;

/// The media types an icon request accepts.
pub const ICON_TYPES: &[&str] = &[
    "image/png",
    "image/x-icon",
    "image/vnd.microsoft.icon",
    "image/*;q=0.5",
];

/// The most sites remembered as having no usable icon this run; past it the list starts over.
pub const MAX_FAILED: usize = 1_024;

/// The most icon addresses of one site that may fail in a run before the site is not asked again.
pub const MAX_TRIES_PER_SITE: usize = 3;

/// What the bridge and its worker threads share.
#[derive(Debug, Default)]
struct Shared {
    /// The site and the address of each request in flight, by request id.
    in_flight: HashMap<u64, (IconKey, SiteUrl)>,
    /// The addresses of each site whose fetch gave no icon this run (at most `MAX_TRIES_PER_SITE`
    /// a site).
    failed: HashMap<IconKey, Vec<SiteUrl>>,
}

/// Where an answer goes: the browser's event queue (on a worker thread).
type Deliver = Arc<dyn Fn(WebEvent) + Send + Sync>;

/// See the module docs.
pub struct NetBridge {
    worker: NetWorker,
    shared: Arc<Mutex<Shared>>,
    next_id: u64,
    send: Deliver,
    /// The updater's configuration, when updates are on (`updater::plan`).
    updates: Option<Arc<Runtime>>,
}

impl NetBridge {
    /// Starts the worker, whose requests send `user_agent` (the pages' own,
    /// `user_agent::full`); each answer goes to `send` (on a worker thread), as a `WebEvent`.
    pub fn spawn(user_agent: String, send: impl Fn(WebEvent) + Send + Sync + 'static) -> NetBridge {
        let shared = Arc::new(Mutex::new(Shared::default()));
        let theirs = Arc::clone(&shared);
        let send: Deliver = Arc::new(send);
        let sender = Arc::clone(&send);
        let worker = NetWorker::spawn(user_agent, move |done| {
            if let Some(event) = answer(&theirs, done) {
                sender(event);
            }
        });
        NetBridge {
            worker,
            shared,
            next_id: 0,
            send,
            updates: None,
        }
    }

    /// The bridge with the updater's configuration (`None`: updates are off, and a request for one
    /// is answered at once as `UpdateFailure::Off`).
    pub fn with_updates(mut self, updates: Option<Arc<Runtime>>) -> NetBridge {
        self.updates = updates;
        self
    }

    /// `Effect::UpdateFetchFeed` or `Effect::UpdateStage`: runs as a job on the pool and answers
    /// with a `WebEvent` (see the module docs). Returns at once.
    pub fn update(&mut self, request: UpdateRequest) {
        let send = Arc::clone(&self.send);
        let Some(rt) = self.updates.clone() else {
            let reply = match &request {
                UpdateRequest::Feed { reply, .. } | UpdateRequest::Stage { reply, .. } => *reply,
            };
            send(WebEvent::UpdateFailed {
                reply,
                why: UpdateFailure::Off,
            });
            return;
        };
        match request {
            UpdateRequest::Feed {
                reply,
                url,
                sig_url,
            } => self.worker.run(move |fetcher| {
                send(updater::feed_event(fetcher, &rt, reply, &url, &sig_url));
            }),
            UpdateRequest::Stage { reply, offer, auto } => self.worker.run(move |fetcher| {
                send(updater::stage_event(fetcher, &rt, reply, &offer, auto));
            }),
        }
    }

    /// `Effect::FetchIcon`: asks for `url`, which may only be one of `declared` (R2). Dropped when
    /// the site is in flight already, when `url` gave nothing earlier this run, or when
    /// `MAX_TRIES_PER_SITE` of the site's addresses did.
    pub fn fetch_icon(&mut self, key: IconKey, url: SiteUrl, declared: Vec<SiteUrl>) {
        // The page that declared the icons is the site the key names (`IconKey::of(page)`, and the
        // engine checks that the tab is still on it): its scheme, host and port are what the
        // purpose needs to refuse a plain-http icon for an https page and a private address for a
        // public one. A key that is not an address cannot happen; it is dropped, never asked.
        let Ok(page) = SiteUrl::parse(key.as_str()) else {
            return;
        };
        let Ok(mut shared) = self.shared.lock() else {
            return;
        };
        let tried = shared
            .failed
            .get(&key)
            .is_some_and(|urls| urls.len() >= MAX_TRIES_PER_SITE || urls.contains(&url));
        if tried || shared.in_flight.values().any(|(k, _)| *k == key) {
            return;
        }
        self.next_id = self.next_id.wrapping_add(1);
        shared.in_flight.insert(self.next_id, (key, url.clone()));
        drop(shared);
        self.worker.fetch(NetRequest {
            id: self.next_id,
            purpose: Purpose::Favicon {
                page,
                page_declared: declared,
            },
            url,
            max_bytes: icons::MAX_ICON_BYTES,
            accept: ICON_TYPES,
        });
    }
}

/// The event for `done` (on a worker thread): `IconFetched` with the icon `accept` keeps, or
/// `None`. `None` for a request the bridge does not know. The icon is decoded (an ICO turned into
/// a PNG) before the shared lock is taken, so the pool's threads decode side by side.
fn answer(shared: &Mutex<Shared>, done: NetDone) -> Option<WebEvent> {
    let png = done.result.ok().and_then(|bytes| icons::accept(&bytes));
    let mut shared = shared.lock().ok()?;
    let (key, url) = shared.in_flight.remove(&done.id)?;
    if png.is_none() {
        if shared.failed.len() >= MAX_FAILED && !shared.failed.contains_key(&key) {
            shared.failed.clear();
        }
        let urls = shared.failed.entry(key.clone()).or_default();
        if urls.len() < MAX_TRIES_PER_SITE && !urls.contains(&url) {
            urls.push(url);
        }
    }
    Some(WebEvent::IconFetched { key, png })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::sync::mpsc::{Receiver, channel};
    use std::time::Duration;

    /// A fixture server on 127.0.0.1: `/icon.png` is a PNG, `/page.html` is HTML, anything else
    /// is a 404. It counts the requests.
    fn serve() -> (u16, Arc<Mutex<Vec<String>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&seen);
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut first = String::new();
                reader.read_line(&mut first).unwrap();
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                        break;
                    }
                }
                let path = first.split(' ').nth(1).unwrap_or("/").to_owned();
                log.lock().unwrap().push(path.clone());
                let (status, body): (&str, Vec<u8>) = match path.as_str() {
                    "/icon.png" => ("200 OK", emblem_testkit::PNG_1X1.to_vec()),
                    "/page.html" => ("200 OK", b"<!doctype html>".to_vec()),
                    _ => ("404 Not Found", Vec::new()),
                };
                let mut stream = stream;
                let head = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(&body);
            }
        });
        (port, seen)
    }

    fn bridge() -> (NetBridge, Receiver<WebEvent>) {
        let (tx, rx) = channel();
        let b = NetBridge::spawn("Mozilla/5.0 test".to_owned(), move |e| {
            let _ = tx.send(e);
        });
        (b, rx)
    }

    fn url(port: u16, path: &str) -> SiteUrl {
        SiteUrl::parse(&format!("http://127.0.0.1:{port}{path}")).unwrap()
    }

    fn next(rx: &Receiver<WebEvent>) -> (String, Option<usize>) {
        match rx.recv_timeout(Duration::from_secs(20)).unwrap() {
            WebEvent::IconFetched { key, png } => {
                (key.as_str().to_owned(), png.map(|p| p.bytes().len()))
            }
            other => panic!("not an IconFetched: {other:?}"),
        }
    }

    #[test]
    fn a_declared_icon_comes_back_as_icon_fetched() {
        let (port, seen) = serve();
        let (mut b, rx) = bridge();
        let page = url(port, "/");
        let key = IconKey::of(&page).unwrap();
        let icon = url(port, "/icon.png");
        b.fetch_icon(key.clone(), icon.clone(), vec![icon]);
        assert_eq!(
            next(&rx),
            (key.as_str().to_owned(), Some(emblem_testkit::PNG_1X1.len()))
        );
        assert_eq!(*seen.lock().unwrap(), ["/icon.png"]);
    }

    #[test]
    fn an_undeclared_url_is_never_asked_and_a_site_that_failed_is_not_asked_again() {
        let (port, seen) = serve();
        let (mut b, rx) = bridge();
        let key = IconKey::of(&url(port, "/")).unwrap();
        // R2: not declared, so refused before any connection; the answer is "no icon".
        b.fetch_icon(
            key.clone(),
            url(port, "/icon.png"),
            vec![url(port, "/other.png")],
        );
        assert_eq!(next(&rx), (key.as_str().to_owned(), None));
        assert!(seen.lock().unwrap().is_empty());
        // The site gave nothing this run: not asked again.
        let icon = url(port, "/icon.png");
        b.fetch_icon(key, icon.clone(), vec![icon]);
        assert!(rx.recv_timeout(Duration::from_millis(500)).is_err());
        assert!(seen.lock().unwrap().is_empty());
    }

    /// Task 11 carry-over (Task 17): a site whose first page gave no icon is asked again when a
    /// later page offers another address (a first page without an icon no longer stops the site's
    /// other pages from getting one until a restart), but never for an address that failed, and
    /// not past `MAX_TRIES_PER_SITE` failed addresses in a run.
    #[test]
    fn a_later_page_of_a_site_may_try_another_address_a_few_times() {
        let (port, seen) = serve();
        let (mut b, rx) = bridge();
        let key = IconKey::of(&url(port, "/")).unwrap();
        let ask = |b: &mut NetBridge, path: &str| {
            let icon = url(port, path);
            b.fetch_icon(key.clone(), icon.clone(), vec![icon]);
        };
        // The first page's icon is a 404: nothing.
        ask(&mut b, "/missing-1.png");
        assert_eq!(next(&rx), (key.as_str().to_owned(), None));
        // The same address again: not asked.
        ask(&mut b, "/missing-1.png");
        assert!(rx.recv_timeout(Duration::from_millis(300)).is_err());
        // A later page declares another one: asked, and it is the icon.
        ask(&mut b, "/icon.png");
        assert_eq!(
            next(&rx),
            (key.as_str().to_owned(), Some(emblem_testkit::PNG_1X1.len()))
        );
        assert_eq!(*seen.lock().unwrap(), ["/missing-1.png", "/icon.png"]);
        // Past the bound, the site is not asked again this run, whatever the address.
        let (port, seen) = serve();
        let key = IconKey::of(&url(port, "/")).unwrap();
        for n in 0..MAX_TRIES_PER_SITE {
            let icon = url(port, &format!("/missing-{n}.png"));
            b.fetch_icon(key.clone(), icon.clone(), vec![icon]);
            assert_eq!(next(&rx), (key.as_str().to_owned(), None));
        }
        let icon = url(port, "/icon.png");
        b.fetch_icon(key, icon.clone(), vec![icon]);
        assert!(rx.recv_timeout(Duration::from_millis(300)).is_err());
        assert_eq!(seen.lock().unwrap().len(), MAX_TRIES_PER_SITE);
    }

    #[test]
    fn what_is_not_an_icon_is_none() {
        let (port, seen) = serve();
        let (mut b, rx) = bridge();
        // A page on the fixture's own address (as the test worlds' pages are), so it may use it.
        for (n, path) in ["/page.html", "/missing.ico"].iter().enumerate() {
            let site = SiteUrl::parse(&format!("http://127.0.0.{}:{port}/", n + 1)).unwrap();
            let key = IconKey::of(&site).unwrap();
            let u = url(port, path);
            b.fetch_icon(key.clone(), u.clone(), vec![u]);
            assert_eq!(next(&rx), (key.as_str().to_owned(), None), "{path}");
        }
        // Both were asked: the answer was "not an icon", not a refusal.
        assert_eq!(*seen.lock().unwrap(), ["/page.html", "/missing.ico"]);
    }

    /// NET-5 through the bridge: the page is the site the key names. A page on a public name (or
    /// on https) cannot make the browser ask `127.0.0.1`, even for an address it declared; a page on
    /// `127.0.0.1` can, and that is what the test worlds do.
    #[test]
    fn the_page_of_the_key_decides_what_may_be_asked() {
        let (port, seen) = serve();
        let (mut b, rx) = bridge();
        let icon = url(port, "/icon.png");
        for site in [
            "http://page.test/",
            "https://page.test/",
            "http://192.168.0.9/",
            &format!("https://127.0.0.1:{port}/"),
        ] {
            let key = IconKey::of(&SiteUrl::parse(site).unwrap()).unwrap();
            b.fetch_icon(key.clone(), icon.clone(), vec![icon.clone()]);
            assert_eq!(next(&rx), (key.as_str().to_owned(), None), "{site}");
        }
        assert!(
            seen.lock().unwrap().is_empty(),
            "a refused address was asked: {:?}",
            seen.lock().unwrap()
        );
        // The page on the same kind of address gets its icon.
        let key = IconKey::of(&url(port, "/")).unwrap();
        b.fetch_icon(key.clone(), icon.clone(), vec![icon]);
        assert_eq!(
            next(&rx),
            (key.as_str().to_owned(), Some(emblem_testkit::PNG_1X1.len()))
        );
        assert_eq!(*seen.lock().unwrap(), ["/icon.png"]);
    }

    #[test]
    fn a_site_in_flight_is_asked_once() {
        let (mut b, _rx) = bridge();
        let key = IconKey::of(&SiteUrl::parse("http://a.test/").unwrap()).unwrap();
        // A request for the site is in flight (as if the worker had it): another is dropped.
        let u = SiteUrl::parse("http://a.test/favicon.ico").unwrap();
        {
            let mut shared = b.shared.lock().unwrap();
            shared.in_flight.insert(999, (key.clone(), u.clone()));
        }
        b.fetch_icon(key, u.clone(), vec![u]);
        assert_eq!(b.shared.lock().unwrap().in_flight.len(), 1);
        assert_eq!(b.next_id, 0);
    }
}
