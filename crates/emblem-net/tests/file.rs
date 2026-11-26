//! Downloads to a file (`Fetcher::get_to_file`, through `NetWorker::run`) against local fixture
//! servers only (a `TcpListener` on 127.0.0.1): no test here touches the network outside this
//! machine. The updater's archive goes this way: streamed, hashed as it arrives, capped, and
//! never left half-written.

use std::error::Error;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use emblem_net::{FileRequest, NetError, NetRequest, NetWorker, Purpose, Received};
use emblem_primitives::SiteUrl;
use sha2::{Digest, Sha256};

type Res<T> = Result<T, Box<dyn Error>>;

const UA: &str = "Mozilla/5.0 (Macintosh) Test/1.0";
const ACCEPT: &[&str] = &["application/zip", "application/octet-stream"];

/// The body `/ok` serves: not all one byte, so a hash over it means something.
fn body(len: usize) -> Vec<u8> {
    (0..len)
        .map(|i| u8::try_from(i.wrapping_mul(31).wrapping_add(7) % 251).unwrap_or(0))
        .collect()
}

fn sha(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

struct Fixture {
    port: u16,
    seen: Arc<Mutex<Vec<String>>>,
}

impl Fixture {
    fn start() -> Res<Fixture> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let port = listener.local_addr()?.port();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&seen);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { return };
                let log = Arc::clone(&log);
                std::thread::spawn(move || serve(stream, port, &log));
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

fn read_head(stream: &mut TcpStream) -> Option<String> {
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

fn serve(mut stream: TcpStream, port: u16, log: &Mutex<Vec<String>>) {
    let Some(head) = read_head(&mut stream) else {
        return;
    };
    let path = head.split_whitespace().nth(1).unwrap_or("/").to_owned();
    if let Ok(mut log) = log.lock() {
        log.push(head);
    }
    let ok = |len: usize, announce: Option<usize>| {
        let mut out = format!(
            "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {}\r\n\r\n",
            announce.unwrap_or(len)
        )
        .into_bytes();
        out.extend_from_slice(&body(len));
        out
    };
    match path.as_str() {
        "/ok" => {
            let _ = stream.write_all(&ok(100_000, None));
        }
        "/empty" => {
            let _ = stream.write_all(&ok(0, None));
        }
        // Says 5 MB and sends them: the announcement alone is over the cap.
        "/announced-big" => {
            let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 5000000\r\n\r\nhi");
        }
        // No Content-Length: the body just ends when the server closes, 200 KB of it.
        "/stream-big" => {
            let mut out = b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n".to_vec();
            out.extend_from_slice(&body(200_000));
            let _ = stream.write_all(&out);
        }
        // Promises 1,000 bytes, sends 100 and hangs up.
        "/short" => {
            let _ = stream.write_all(&ok(100, Some(1_000)));
        }
        // Headers, 10 bytes, then nothing for 5 s.
        "/stall" => {
            let _ = stream.write_all(&ok(10, Some(1_000)));
            let _ = stream.flush();
            std::thread::sleep(Duration::from_secs(5));
        }
        "/away" => {
            let head = format!(
                "HTTP/1.1 302 Found\r\nLocation: http://localhost:{port}/ok\r\nContent-Length: 0\r\n\r\n"
            );
            let _ = stream.write_all(head.as_bytes());
        }
        // GitHub Releases' shape (ADR-008): the feed host (127.0.0.1) sends `latest` to the tag on
        // itself (relative, with a cookie it hopes to get back), the tag to the "asset host"
        // (localhost, the CDN's stand-in) with a signed query, and that serves the body.
        "/latest/asset.zip" => {
            let head = "HTTP/1.1 302 Found\r\nLocation: /v1/asset.zip\r\nSet-Cookie: session=secret; Path=/\r\nContent-Length: 0\r\n\r\n";
            let _ = stream.write_all(head.as_bytes());
        }
        "/v1/asset.zip" => {
            let head = format!(
                "HTTP/1.1 302 Found\r\nLocation: http://localhost:{port}/cdn/asset.zip?sig=abc\r\nSet-Cookie: cdn=secret\r\nContent-Length: 0\r\n\r\n"
            );
            let _ = stream.write_all(head.as_bytes());
        }
        "/cdn/asset.zip?sig=abc" => {
            let _ = stream.write_all(&ok(100_000, None));
        }
        // To a host that is not on the list ([::1] is loopback too, but not "the CDN").
        "/to-evil" => {
            let head = format!(
                "HTTP/1.1 302 Found\r\nLocation: http://[::1]:{port}/cdn/asset.zip?sig=abc\r\nContent-Length: 0\r\n\r\n"
            );
            let _ = stream.write_all(head.as_bytes());
        }
        // To the asset host with credentials in the address.
        "/to-cred" => {
            let head = format!(
                "HTTP/1.1 302 Found\r\nLocation: http://user:pw@localhost:{port}/cdn/asset.zip?sig=abc\r\nContent-Length: 0\r\n\r\n"
            );
            let _ = stream.write_all(head.as_bytes());
        }
        // To the asset host on another port.
        "/to-port" => {
            let head = format!(
                "HTTP/1.1 302 Found\r\nLocation: http://localhost:{}/cdn/asset.zip?sig=abc\r\nContent-Length: 0\r\n\r\n",
                port.wrapping_add(1)
            );
            let _ = stream.write_all(head.as_bytes());
        }
        // A 303 to the asset host: not one of the followed statuses.
        "/see-other" => {
            let head = format!(
                "HTTP/1.1 303 See Other\r\nLocation: http://localhost:{port}/cdn/asset.zip?sig=abc\r\nContent-Length: 0\r\n\r\n"
            );
            let _ = stream.write_all(head.as_bytes());
        }
        // A loop between two addresses on the asset host.
        "/loop-a" => {
            let head = format!(
                "HTTP/1.1 302 Found\r\nLocation: http://localhost:{port}/loop-b\r\nContent-Length: 0\r\n\r\n"
            );
            let _ = stream.write_all(head.as_bytes());
        }
        "/loop-b" => {
            let head = format!(
                "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:{port}/loop-a\r\nContent-Length: 0\r\n\r\n"
            );
            let _ = stream.write_all(head.as_bytes());
        }
        // Four hops before the body: one too many.
        p if p.starts_with("/hop") => {
            let n: u8 = p.trim_start_matches("/hop").parse().unwrap_or(9);
            let next = if n >= 4 {
                "/cdn/asset.zip?sig=abc".to_owned()
            } else {
                format!("/hop{}", n + 1)
            };
            let head = format!(
                "HTTP/1.1 302 Found\r\nLocation: http://localhost:{port}{next}\r\nContent-Length: 0\r\n\r\n"
            );
            let _ = stream.write_all(head.as_bytes());
        }
        "/same" => {
            let head = "HTTP/1.1 301 Moved\r\nLocation: /ok\r\nContent-Length: 0\r\n\r\n";
            let _ = stream.write_all(head.as_bytes());
        }
        _ => {
            let _ = stream.write_all(
                b"HTTP/1.1 404 Not Found\r\nConnection: close\r\nContent-Length: 4\r\n\r\nnope",
            );
        }
    }
}

fn worker() -> NetWorker {
    NetWorker::spawn(UA.to_owned(), |_| {})
}

/// Runs one download on the worker's pool and waits for its answer.
fn download(w: &NetWorker, req: FileRequest) -> Res<Result<Received, NetError>> {
    let (tx, rx): (_, Receiver<Result<Received, NetError>>) = channel();
    w.run(move |fetcher| {
        let _ = tx.send(fetcher.get_to_file(&req));
    });
    Ok(rx.recv_timeout(Duration::from_secs(30))?)
}

/// The icon purpose of a page on the fixture's own address (`127.0.0.1`).
fn favicon(url: &SiteUrl) -> Res<Purpose> {
    Ok(Purpose::Favicon {
        page: SiteUrl::parse("http://127.0.0.1/")?,
        page_declared: vec![url.clone()],
    })
}

fn request(purpose: Purpose, url: SiteUrl, dest: &Path, max: u64) -> FileRequest {
    FileRequest {
        purpose,
        url,
        dest: dest.to_path_buf(),
        max_bytes: max,
        accept: ACCEPT,
    }
}

fn dest(dir: &tempfile::TempDir) -> PathBuf {
    dir.path().join("Emblem.zip")
}

#[cfg(unix)]
#[test]
fn the_body_lands_in_the_file_with_its_hash_and_a_private_mode() -> Res<()> {
    use std::os::unix::fs::PermissionsExt as _;
    let server = Fixture::start()?;
    let dir = tempfile::tempdir()?;
    let url = server.url("127.0.0.1", "/ok")?;
    let got = download(
        &worker(),
        request(favicon(&url)?, url, &dest(&dir), 1_000_000),
    )?;
    let want = body(100_000);
    assert_eq!(
        got,
        Ok(Received {
            bytes: 100_000,
            sha256: sha(&want)
        })
    );
    assert_eq!(std::fs::read(dest(&dir))?, want);
    let mode = std::fs::metadata(dest(&dir))?.permissions().mode() & 0o777;
    assert_eq!(mode, 0o600, "{mode:o}");
    // No cookie, the media types asked for, our user agent.
    let seen = server.requests();
    assert_eq!(seen.len(), 1);
    let lower = seen[0].to_ascii_lowercase();
    assert!(!lower.contains("\r\ncookie:"));
    assert!(lower.contains("\r\naccept: application/zip, application/octet-stream\r\n"));
    assert!(lower.contains(&format!("\r\nuser-agent: {}\r\n", UA.to_ascii_lowercase())));
    Ok(())
}

#[test]
fn an_empty_body_is_an_empty_file() -> Res<()> {
    let server = Fixture::start()?;
    let dir = tempfile::tempdir()?;
    let url = server.url("127.0.0.1", "/empty")?;
    let got = download(&worker(), request(favicon(&url)?, url, &dest(&dir), 10))?;
    assert_eq!(
        got,
        Ok(Received {
            bytes: 0,
            sha256: sha(b"")
        })
    );
    assert_eq!(std::fs::metadata(dest(&dir))?.len(), 0);
    Ok(())
}

#[test]
fn a_body_past_the_cap_is_refused_and_no_file_is_left() -> Res<()> {
    let server = Fixture::start()?;
    let dir = tempfile::tempdir()?;
    // The cap is exact: 100,000 bytes fit under 100,000, not under 99,999.
    let url = server.url("127.0.0.1", "/ok")?;
    let w = worker();
    let got = download(
        &w,
        request(favicon(&url)?, url.clone(), &dest(&dir), 99_999),
    )?;
    assert_eq!(got, Err(NetError::TooLarge));
    assert!(!dest(&dir).exists(), "a partial file was left");
    let got = download(&w, request(favicon(&url)?, url, &dest(&dir), 100_000))?;
    assert_eq!(got.map(|r| r.bytes), Ok(100_000));
    Ok(())
}

#[test]
fn a_server_that_announces_too_much_makes_no_file_at_all() -> Res<()> {
    let server = Fixture::start()?;
    let dir = tempfile::tempdir()?;
    let url = server.url("127.0.0.1", "/announced-big")?;
    let got = download(
        &worker(),
        request(favicon(&url)?, url, &dest(&dir), 1_000_000),
    )?;
    assert_eq!(got, Err(NetError::TooLarge));
    assert!(!dest(&dir).exists());
    Ok(())
}

#[test]
fn a_body_with_no_length_is_cut_off_at_the_cap_and_the_partial_file_removed() -> Res<()> {
    let server = Fixture::start()?;
    let dir = tempfile::tempdir()?;
    let url = server.url("127.0.0.1", "/stream-big")?;
    let got = download(&worker(), request(favicon(&url)?, url, &dest(&dir), 50_000))?;
    assert_eq!(got, Err(NetError::TooLarge));
    assert!(!dest(&dir).exists(), "the partial file was left");
    Ok(())
}

#[test]
fn a_connection_that_drops_mid_body_leaves_no_file() -> Res<()> {
    let server = Fixture::start()?;
    let dir = tempfile::tempdir()?;
    let url = server.url("127.0.0.1", "/short")?;
    let got = download(
        &worker(),
        request(favicon(&url)?, url, &dest(&dir), 1_000_000),
    )?;
    assert!(
        matches!(got, Err(NetError::Failed(_) | NetError::Timeout)),
        "{got:?}"
    );
    assert!(!dest(&dir).exists());
    Ok(())
}

#[test]
fn a_status_that_is_not_a_success_is_refused_and_no_file_is_made() -> Res<()> {
    let server = Fixture::start()?;
    let dir = tempfile::tempdir()?;
    let url = server.url("127.0.0.1", "/missing")?;
    let got = download(&worker(), request(favicon(&url)?, url, &dest(&dir), 1_000))?;
    assert_eq!(got, Err(NetError::Status(404)));
    assert!(!dest(&dir).exists());
    Ok(())
}

#[test]
fn a_redirect_to_another_host_is_refused_and_never_followed() -> Res<()> {
    let server = Fixture::start()?;
    let dir = tempfile::tempdir()?;
    let away = server.url("127.0.0.1", "/away")?;
    let got = download(
        &worker(),
        request(favicon(&away)?, away, &dest(&dir), 1_000_000),
    )?;
    assert_eq!(got, Err(NetError::Denied));
    assert!(!dest(&dir).exists());
    // The first request went out; the redirect's target was never asked for.
    let seen = server.requests();
    assert_eq!(seen.len(), 1, "{seen:?}");
    assert!(seen[0].starts_with("GET /away "), "{seen:?}");
    Ok(())
}

#[test]
fn a_same_host_redirect_is_followed() -> Res<()> {
    let server = Fixture::start()?;
    let dir = tempfile::tempdir()?;
    let same = server.url("127.0.0.1", "/same")?;
    let got = download(
        &worker(),
        request(favicon(&same)?, same, &dest(&dir), 1_000_000),
    )?;
    assert_eq!(got.map(|r| r.bytes), Ok(100_000));
    assert_eq!(server.requests().len(), 2);
    Ok(())
}

#[test]
fn a_url_the_purpose_does_not_allow_opens_no_connection() -> Res<()> {
    let server = Fixture::start()?;
    let dir = tempfile::tempdir()?;
    let declared = server.url("127.0.0.1", "/ok")?;
    let other = server.url("127.0.0.1", "/empty")?;
    let got = download(
        &worker(),
        request(favicon(&declared)?, other, &dest(&dir), 1_000),
    )?;
    assert_eq!(got, Err(NetError::Denied));
    assert!(server.requests().is_empty());
    assert!(!dest(&dir).exists());
    // The real update purpose is https only: a plain http address, loopback or not, is refused
    // before any connection, whatever host it names.
    let update = Purpose::Update {
        feed_host: "127.0.0.1".to_owned(),
        asset_hosts: &["localhost"],
    };
    let http = server.url("127.0.0.1", "/ok")?;
    let got = download(&worker(), request(update, http, &dest(&dir), 1_000_000))?;
    assert_eq!(got, Err(NetError::Denied));
    assert!(server.requests().is_empty());
    assert!(!dest(&dir).exists());
    Ok(())
}

#[test]
fn a_file_that_is_already_there_is_never_overwritten() -> Res<()> {
    let server = Fixture::start()?;
    let dir = tempfile::tempdir()?;
    std::fs::write(dest(&dir), b"precious")?;
    let url = server.url("127.0.0.1", "/ok")?;
    let got = download(
        &worker(),
        request(favicon(&url)?, url, &dest(&dir), 1_000_000),
    )?;
    assert!(matches!(got, Err(NetError::Disk(_))), "{got:?}");
    assert_eq!(std::fs::read(dest(&dir))?, b"precious");
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_link_at_the_destination_is_not_followed() -> Res<()> {
    let server = Fixture::start()?;
    let dir = tempfile::tempdir()?;
    let target = dir.path().join("victim");
    std::fs::write(&target, b"victim")?;
    std::os::unix::fs::symlink(&target, dest(&dir))?;
    let url = server.url("127.0.0.1", "/ok")?;
    let got = download(
        &worker(),
        request(favicon(&url)?, url, &dest(&dir), 1_000_000),
    )?;
    assert!(matches!(got, Err(NetError::Disk(_))), "{got:?}");
    assert_eq!(std::fs::read(&target)?, b"victim");
    // And a link to nowhere: still not followed, nothing created behind it.
    let dir2 = tempfile::tempdir()?;
    let nowhere = dir2.path().join("nowhere");
    std::os::unix::fs::symlink(&nowhere, dest(&dir2))?;
    let url = server.url("127.0.0.1", "/ok")?;
    let got = download(
        &worker(),
        request(favicon(&url)?, url, &dest(&dir2), 1_000_000),
    )?;
    assert!(matches!(got, Err(NetError::Disk(_))), "{got:?}");
    assert!(!nowhere.exists());
    Ok(())
}

#[test]
fn a_folder_that_is_not_there_is_a_disk_error() -> Res<()> {
    let server = Fixture::start()?;
    let dir = tempfile::tempdir()?;
    let url = server.url("127.0.0.1", "/ok")?;
    let missing = dir.path().join("no-such-folder").join("Emblem.zip");
    let got = download(&worker(), request(favicon(&url)?, url, &missing, 1_000_000))?;
    assert!(matches!(got, Err(NetError::Disk(_))), "{got:?}");
    assert!(!missing.exists());
    Ok(())
}

/// A job asks for a body in memory too, through the same checks, and several jobs run side by side
/// on the pool (the updater's feed check and a download do).
#[test]
fn a_job_can_do_a_sequence_and_runs_beside_others() -> Res<()> {
    let server = Fixture::start()?;
    let dir = tempfile::tempdir()?;
    let url = server.url("127.0.0.1", "/ok")?;
    let w = worker();
    let (tx, rx) = channel();
    for n in 0..3_u8 {
        let (tx, url, path) = (tx.clone(), url.clone(), dir.path().join(format!("f{n}")));
        let purpose = favicon(&url)?;
        w.run(move |fetcher| {
            let small = fetcher.get(&NetRequest {
                id: 0,
                purpose: purpose.clone(),
                url: url.clone(),
                max_bytes: 10,
                accept: ACCEPT,
            });
            let big = fetcher.get_to_file(&FileRequest {
                purpose,
                url: url.clone(),
                dest: path,
                max_bytes: 1_000_000,
                accept: ACCEPT,
            });
            let _ = tx.send((n, small, big.map(|r| r.bytes)));
        });
    }
    let mut answers: Vec<_> = (0..3)
        .map(|_| rx.recv_timeout(Duration::from_secs(30)))
        .collect::<Result<_, _>>()?;
    answers.sort_by_key(|a| a.0);
    for (n, small, big) in answers {
        assert_eq!(small, Err(NetError::TooLarge), "{n}");
        assert_eq!(big, Ok(100_000), "{n}");
    }
    // A job that panics does not take its thread (or the pool) with it.
    w.run(|_| std::panic::resume_unwind(Box::new("a job's bug")));
    let url2 = server.url("127.0.0.1", "/ok")?;
    let got = download(
        &w,
        request(favicon(&url2)?, url2, &dir.path().join("after"), 1_000_000),
    )?;
    assert_eq!(got.map(|r| r.bytes), Ok(100_000));
    Ok(())
}

/// The updater's own purpose, against a loopback feed: the debug-only seam. (A release build has
/// no such purpose; `purpose.rs` proves the real `Update` refuses http there.)
#[cfg(debug_assertions)]
#[test]
fn the_update_seam_downloads_from_its_one_loopback_port() -> Res<()> {
    let server = Fixture::start()?;
    let dir = tempfile::tempdir()?;
    let url = server.url("127.0.0.1", "/ok")?;
    let seam = Purpose::UpdateTestLoopback {
        port: server.port,
        asset_hosts: &[],
    };
    let got = download(
        &worker(),
        request(seam, url.clone(), &dest(&dir), 1_000_000),
    )?;
    assert_eq!(got.map(|r| r.bytes), Ok(100_000));
    // Another port is refused before any connection.
    let wrong = Purpose::UpdateTestLoopback {
        port: server.port.wrapping_add(1),
        asset_hosts: &[],
    };
    let before = server.requests().len();
    let dir2 = tempfile::tempdir()?;
    let got = download(&worker(), request(wrong, url, &dest(&dir2), 1_000_000))?;
    assert_eq!(got, Err(NetError::Denied));
    assert_eq!(server.requests().len(), before);
    // A redirect to another host (localhost is not 127.0.0.1) is refused for the seam too.
    let away = server.url("127.0.0.1", "/away")?;
    let seam = Purpose::UpdateTestLoopback {
        port: server.port,
        asset_hosts: &[],
    };
    let dir3 = tempfile::tempdir()?;
    let got = download(&worker(), request(seam, away, &dest(&dir3), 1_000_000))?;
    assert_eq!(got, Err(NetError::Denied));
    Ok(())
}

/// The seam with `localhost` as the asset host: what the real `Update` purpose does with GitHub's
/// CDN names, on loopback (ADR-008).
#[cfg(debug_assertions)]
fn github_like(port: u16) -> Purpose {
    Purpose::UpdateTestLoopback {
        port,
        asset_hosts: &["localhost"],
    }
}

/// ADR-008 on the wire: the feed host's redirect to itself, then to the allowed asset host, is
/// followed (two hops), the body is the asset host's and its hash is of exactly those bytes, and
/// no hop carries a cookie (the server set two) or an `Authorization` header.
#[cfg(debug_assertions)]
#[test]
fn an_update_redirect_to_the_asset_host_is_followed_and_carries_nothing() -> Res<()> {
    let server = Fixture::start()?;
    let dir = tempfile::tempdir()?;
    let url = server.url("127.0.0.1", "/latest/asset.zip")?;
    let got = download(
        &worker(),
        request(github_like(server.port), url, &dest(&dir), 1_000_000),
    )?;
    let want = body(100_000);
    assert_eq!(
        got,
        Ok(Received {
            bytes: 100_000,
            sha256: sha(&want)
        })
    );
    assert_eq!(std::fs::read(dest(&dir))?, want);
    let seen = server.requests();
    assert_eq!(seen.len(), 3, "{seen:?}");
    assert!(seen[0].starts_with("GET /latest/asset.zip "), "{seen:?}");
    assert!(seen[1].starts_with("GET /v1/asset.zip "), "{seen:?}");
    assert!(
        seen[2].starts_with("GET /cdn/asset.zip?sig=abc "),
        "{seen:?}"
    );
    assert!(
        seen[2]
            .to_ascii_lowercase()
            .contains(&format!("\r\nhost: localhost:{}\r\n", server.port)),
        "{seen:?}"
    );
    for head in &seen {
        let lower = head.to_ascii_lowercase();
        assert!(!lower.contains("\r\ncookie:"), "{head}");
        assert!(!lower.contains("\r\nauthorization:"), "{head}");
        assert!(!lower.contains("\r\nproxy-authorization:"), "{head}");
        assert!(!lower.contains("secret"), "{head}");
    }
    // The same through `get` (the feed and the signatures go this way).
    let small = {
        let (tx, rx) = channel();
        let url = server.url("127.0.0.1", "/latest/asset.zip")?;
        let purpose = github_like(server.port);
        worker().run(move |fetcher| {
            let _ = tx.send(fetcher.get(&NetRequest {
                id: 0,
                purpose,
                url,
                max_bytes: 1_000_000,
                accept: ACCEPT,
            }));
        });
        rx.recv_timeout(Duration::from_secs(30))?
    };
    assert_eq!(small.map(|b| sha(&b)), Ok(sha(&want)));
    Ok(())
}

/// ADR-008: every redirect the rule refuses is `Denied` (`EgressDenied`), its target is never asked
/// for, and no file is made: another host, credentials, another port, a 303, a loop, a fourth hop.
#[cfg(debug_assertions)]
#[test]
fn an_update_redirect_the_rule_refuses_downloads_nothing() -> Res<()> {
    let server = Fixture::start()?;
    // (start, requests the server sees: the refused target is never one of them)
    for (start, asked) in [
        ("/to-evil", 1),
        ("/to-cred", 1),
        ("/to-port", 1),
        ("/see-other", 1),
        ("/loop-a", 2),
        ("/hop1", 4),
    ] {
        let before = server.requests().len();
        let dir = tempfile::tempdir()?;
        let url = server.url("127.0.0.1", start)?;
        let got = download(
            &worker(),
            request(github_like(server.port), url, &dest(&dir), 1_000_000),
        )?;
        assert_eq!(got, Err(NetError::Denied), "{start}");
        assert_eq!(
            got.err().map(|e| e.code()),
            Some(emblem_primitives::ErrorCode::EgressDenied)
        );
        assert!(!dest(&dir).exists(), "{start}: a file was made");
        let seen = server.requests();
        let new: Vec<_> = seen.get(before..).unwrap_or_default().to_vec();
        assert_eq!(new.len(), asked, "{start}: {new:?}");
        assert!(
            new.iter().all(|h| !h.starts_with("GET /cdn/")),
            "{start}: the refused target was asked for: {new:?}"
        );
    }
    // With no asset host on the list, the very redirect that worked above is refused.
    let dir = tempfile::tempdir()?;
    let url = server.url("127.0.0.1", "/latest/asset.zip")?;
    let bare = Purpose::UpdateTestLoopback {
        port: server.port,
        asset_hosts: &[],
    };
    let got = download(&worker(), request(bare, url, &dest(&dir), 1_000_000))?;
    assert_eq!(got, Err(NetError::Denied));
    assert!(!dest(&dir).exists());
    Ok(())
}
