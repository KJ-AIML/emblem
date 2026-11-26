//! One blocking GET, as R2 allows it: checked by `allowed` before any connection, an ephemeral
//! agent (no connection kept, no cookies), the system's TLS and trust store, an 8 s budget for
//! the whole request, redirects followed by hand and only to the same host (an update's may also
//! go to the blueprint's asset hosts, GitHub's CDN: `follow_update_redirect`, ADR-008), and the
//! body read with `max_bytes` enforced as it comes. Every hop is a new request on a new agent with
//! the same two headers (`Accept`, `User-Agent`): no cookie, no `Authorization`, nothing the
//! previous answer set is ever carried to the next host.
//!
//! Two ways to take the body, with the same purpose check and the same redirect rule:
//! - `fetch`: the body in memory, for a small answer (an icon, the update feed: at most
//!   `max_bytes`, a few KiB);
//! - `fetch_to_file`: the body streamed to a file in `CHUNK`-sized pieces and hashed (SHA-256) as
//!   it arrives, for a large one (the update archive, about 15 MB): nothing larger than one chunk
//!   is ever held, a total cap (`max_bytes`) is enforced as it comes, the file is created new
//!   (never overwriting, never through a link) with mode 0600, and it is deleted again on any
//!   failure. The budget is `FILE_TIMEOUT` instead of 8 s.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};
use ureq::tls::{RootCerts, TlsConfig, TlsProvider};

use crate::purpose::{UpdateRedirects, allowed, follow_update_redirect, redirect_allowed};
use crate::{NetError, NetRequest, Purpose};
use emblem_primitives::SiteUrl;

/// The most time one request may take, redirects included.
pub const TIMEOUT: Duration = Duration::from_secs(8);
/// The most time a download to a file may take, redirects and the whole body included: a 15 MB
/// archive on a slow line needs minutes, not 8 s, and a server that drips the body is cut off here.
pub const FILE_TIMEOUT: Duration = Duration::from_secs(600);
/// The most redirects followed (each one to the same host, or for an update to an asset host).
pub const MAX_REDIRECTS: usize = 3;
/// How much is read at a time.
const CHUNK: usize = 16 * 1024;

/// Runs `req` (see the module docs), sending `user_agent`.
pub(crate) fn fetch(req: &NetRequest, user_agent: &str) -> Result<Vec<u8>, NetError> {
    fetch_within(req, user_agent, TIMEOUT)
}

/// `fetch` with a budget of `budget` for the whole request.
fn fetch_within(req: &NetRequest, user_agent: &str, budget: Duration) -> Result<Vec<u8>, NetError> {
    let accept = req.accept.join(", ");
    let mut response = open(&req.purpose, &req.url, &accept, user_agent, budget)?;
    read_capped(response.body_mut().as_reader(), req.max_bytes)
}

/// One download to a file: `url` under `purpose`, written to the new file `dest`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileRequest {
    pub purpose: Purpose,
    pub url: SiteUrl,
    /// The file to create: it must not exist (not even as a link); it is made with mode 0600 and
    /// removed again when the download fails.
    pub dest: PathBuf,
    /// The most bytes the body may have; past it (by `Content-Length`, or as it comes) the request
    /// fails with `NetError::TooLarge`.
    pub max_bytes: u64,
    /// The media types sent in `Accept`.
    pub accept: &'static [&'static str],
}

/// What a download to a file came to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Received {
    /// The bytes written.
    pub bytes: u64,
    /// The SHA-256 of exactly those bytes, hashed as they arrived.
    pub sha256: [u8; 32],
}

/// Runs `req` (see the module docs), sending `user_agent`.
pub(crate) fn fetch_to_file(req: &FileRequest, user_agent: &str) -> Result<Received, NetError> {
    fetch_to_file_within(req, user_agent, FILE_TIMEOUT)
}

/// `fetch_to_file` with a budget of `budget` for the whole download.
fn fetch_to_file_within(
    req: &FileRequest,
    user_agent: &str,
    budget: Duration,
) -> Result<Received, NetError> {
    let deadline = Instant::now() + budget;
    let accept = req.accept.join(", ");
    let mut response = open(&req.purpose, &req.url, &accept, user_agent, budget)?;
    // A server that says how much it will send, and says too much: no file is made at all.
    let announced = response
        .headers()
        .get("content-length")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<u64>().ok());
    if announced.is_some_and(|n| n > req.max_bytes) {
        return Err(NetError::TooLarge);
    }
    let mut file = create_new_private(&req.dest)?;
    let streamed = stream_to(
        response.body_mut().as_reader(),
        &mut file,
        req.max_bytes,
        deadline,
    );
    let done = streamed.and_then(|received| {
        // On disk before the caller verifies and trusts it.
        file.sync_all().map_err(disk_error)?;
        Ok(received)
    });
    drop(file);
    if done.is_err() {
        // A partial file is never left behind. (Only the file this call made: `create_new` means
        // nothing else was ever at that path.)
        let _gone = std::fs::remove_file(&req.dest);
    }
    done
}

/// Creates `path` as a new file for writing (mode 0600 on Unix; on Windows it inherits the
/// destination folder's user ACL). It must not exist: an existing file or a link (even a dangling
/// one) there is refused, never followed and never overwritten (`O_CREAT | O_EXCL` on Unix,
/// `create_new` on Windows).
fn create_new_private(path: &Path) -> Result<std::fs::File, NetError> {
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.mode(0o600);
    }
    opts.open(path).map_err(disk_error)
}

fn disk_error(e: std::io::Error) -> NetError {
    NetError::Disk(e.kind().to_string())
}

/// Copies `body` to `out` in `CHUNK`-sized pieces, hashing as it goes: the bytes and their SHA-256.
/// `TooLarge` as soon as the body passes `max_bytes` (the rest is not read), `Timeout` once
/// `deadline` has passed, `Disk` when `out` fails. One buffer of `CHUNK` bytes is all it holds.
fn stream_to(
    mut body: impl Read,
    out: &mut impl Write,
    max_bytes: u64,
    deadline: Instant,
) -> Result<Received, NetError> {
    let mut hasher = Sha256::new();
    let mut chunk = vec![0_u8; CHUNK];
    let mut total = 0_u64;
    loop {
        if Instant::now() > deadline {
            return Err(NetError::Timeout);
        }
        let n = body.read(&mut chunk).map_err(read_error)?;
        if n == 0 {
            break;
        }
        total = total.saturating_add(u64::try_from(n).unwrap_or(u64::MAX));
        if total > max_bytes {
            return Err(NetError::TooLarge);
        }
        let piece = chunk.get(..n).unwrap_or_default();
        hasher.update(piece);
        out.write_all(piece).map_err(disk_error)?;
    }
    Ok(Received {
        bytes: total,
        sha256: hasher.finalize().into(),
    })
}

/// The final successful response to a GET of `url` under `purpose`: `allowed` is asked before any
/// connection, and again for every redirect (`redirect_allowed`: the same host, never down from
/// https, at most `MAX_REDIRECTS`; for an update `follow_update_redirect`, whose every refusal is
/// `NetError::Denied`), all within `budget`. A status that is not 2xx is `NetError::Status`.
fn open(
    purpose: &Purpose,
    url: &SiteUrl,
    accept: &str,
    user_agent: &str,
    budget: Duration,
) -> Result<ureq::http::Response<ureq::Body>, NetError> {
    allowed(purpose, url).map_err(|_| NetError::Denied)?;
    let deadline = Instant::now() + budget;
    let start = url;
    let update_rule = UpdateRedirects::of(purpose, start);
    let mut visited = vec![start.clone()];
    let mut url = start.clone();
    for _ in 0..=MAX_REDIRECTS {
        let left = deadline
            .checked_duration_since(Instant::now())
            .filter(|d| !d.is_zero())
            .ok_or(NetError::Timeout)?;
        let response = agent(left, user_agent)
            .get(url.as_str())
            .header("Accept", accept)
            .call()
            .map_err(from_ureq)?;
        let status = response.status().as_u16();
        if (300..400).contains(&status) {
            let location = response
                .headers()
                .get("location")
                .and_then(|v| v.to_str().ok());
            let next = match &update_rule {
                Some(rule) => follow_update_redirect(rule, &url, &visited, status, location)
                    .map_err(|_| NetError::Denied)?,
                None => {
                    let next = location
                        .and_then(|location| url.join(location))
                        .ok_or(NetError::Status(status))?;
                    if !redirect_allowed(purpose, &url, &next) {
                        return Err(NetError::Denied);
                    }
                    next
                }
            };
            visited.push(next.clone());
            url = next;
            continue;
        }
        if !(200..300).contains(&status) {
            return Err(NetError::Status(status));
        }
        return Ok(response);
    }
    Err(NetError::TooManyRedirects)
}

/// A fresh agent for one request: nothing is shared with another request (no pool, no cookie
/// jar: the `cookies` feature is off), no proxy from the environment, redirects left to
/// `fetch`, every status handed back, `timeout` for the whole call (the body's read included),
/// and the pages' own `user_agent`, so the request has no fingerprint of its own.
fn agent(timeout: Duration, user_agent: &str) -> ureq::Agent {
    let tls = TlsConfig::builder()
        .provider(TlsProvider::NativeTls)
        .root_certs(RootCerts::PlatformVerifier)
        .build();
    ureq::Agent::config_builder()
        .timeout_global(Some(timeout))
        .max_redirects(0)
        .http_status_as_error(false)
        .max_idle_connections(0)
        .proxy(None)
        .user_agent(user_agent)
        .tls_config(tls)
        .build()
        .into()
}

/// The whole of `body`, or `TooLarge` as soon as it passes `max_bytes` (the rest is not read).
fn read_capped(mut body: impl std::io::Read, max_bytes: usize) -> Result<Vec<u8>, NetError> {
    let mut out = Vec::new();
    let mut chunk = vec![0_u8; CHUNK];
    loop {
        let n = body.read(&mut chunk).map_err(read_error)?;
        if n == 0 {
            return Ok(out);
        }
        if out.len().saturating_add(n) > max_bytes {
            return Err(NetError::TooLarge);
        }
        out.extend_from_slice(chunk.get(..n).unwrap_or_default());
    }
}

/// A failed read of the body: the budget ran out (`Timeout`), or anything else (`Failed`).
fn read_error(e: std::io::Error) -> NetError {
    let ureq_timeout = e
        .get_ref()
        .and_then(|inner| inner.downcast_ref::<ureq::Error>())
        .is_some_and(|inner| matches!(inner, ureq::Error::Timeout(_)));
    if ureq_timeout
        || matches!(
            e.kind(),
            std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
        )
    {
        NetError::Timeout
    } else {
        NetError::Failed(e.to_string())
    }
}

fn from_ureq(e: ureq::Error) -> NetError {
    match e {
        ureq::Error::Timeout(_) => NetError::Timeout,
        other => NetError::Failed(other.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Purpose;
    use emblem_primitives::SiteUrl;
    use std::net::TcpListener;

    #[test]
    fn a_body_that_stalls_past_the_budget_is_a_timeout() {
        // Headers and 10 of 1,000 promised bytes, then nothing for 5 s.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut buf = [0_u8; 1024];
                let _ = stream.read(&mut buf);
                let _ =
                    stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 1000\r\n\r\n0123456789");
                let _ = stream.flush();
                std::thread::sleep(Duration::from_secs(5));
            }
        });
        let url = SiteUrl::parse(&format!("http://127.0.0.1:{port}/slow.png")).unwrap();
        let req = NetRequest {
            id: 1,
            purpose: Purpose::Favicon {
                page: url.clone(),
                page_declared: vec![url.clone()],
            },
            url,
            max_bytes: 4096,
            accept: &["image/png"],
        };
        let started = Instant::now();
        assert_eq!(
            fetch_within(&req, "ua", Duration::from_millis(400)),
            Err(NetError::Timeout)
        );
        assert!(started.elapsed() < Duration::from_secs(3));
    }

    #[test]
    fn a_body_past_the_limit_is_refused_while_it_is_read() {
        let body = vec![7_u8; 100];
        assert_eq!(read_capped(&body[..], 100), Ok(body.clone()));
        assert_eq!(read_capped(&body[..], 99), Err(NetError::TooLarge));
        assert_eq!(read_capped(&[][..], 0), Ok(Vec::new()));
        // A body that never ends is cut off after the limit, not read to its end.
        let endless = std::io::repeat(1).take(u64::MAX);
        assert_eq!(read_capped(endless, 64 * 1024), Err(NetError::TooLarge));
    }
    /// A writer that keeps nothing: it counts, and remembers the biggest single write it was given.
    #[derive(Default)]
    struct Counting {
        total: u64,
        biggest: usize,
    }

    impl Write for Counting {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.total += u64::try_from(buf.len()).unwrap_or(0);
            self.biggest = self.biggest.max(buf.len());
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// An archive of about 15 MB is never held whole: the whole 48 MiB below goes through one buffer
    /// of `CHUNK` bytes (no write is bigger), and the hash is of every byte.
    #[test]
    fn a_big_body_streams_in_chunks_and_is_hashed_as_it_goes() {
        let n = 48 * 1024 * 1024_u64;
        let mut out = Counting::default();
        let far = Instant::now() + Duration::from_secs(600);
        let got = stream_to(std::io::repeat(7).take(n), &mut out, n, far).unwrap();
        assert_eq!(got.bytes, n);
        assert_eq!(out.total, n);
        assert!(out.biggest <= CHUNK, "a write of {} bytes", out.biggest);
        let mut expect = Sha256::new();
        let block = vec![7_u8; CHUNK];
        for _ in 0..(n / u64::try_from(CHUNK).unwrap_or(1)) {
            expect.update(&block);
        }
        assert_eq!(got.sha256, <[u8; 32]>::from(expect.finalize()));
        // One byte over the cap and the stream stops, having written no more than the cap.
        let mut out = Counting::default();
        let got = stream_to(std::io::repeat(7).take(n), &mut out, n - 1, far);
        assert_eq!(got, Err(NetError::TooLarge));
        assert!(out.total < n, "{} bytes written", out.total);
    }

    #[test]
    fn a_failing_disk_and_a_spent_deadline_are_their_own_errors() {
        struct Full;
        impl Write for Full {
            fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
                Err(std::io::Error::new(
                    std::io::ErrorKind::StorageFull,
                    "no space left",
                ))
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let far = Instant::now() + Duration::from_secs(60);
        assert!(matches!(
            stream_to(&b"abc"[..], &mut Full, 10, far),
            Err(NetError::Disk(_))
        ));
        let past = Instant::now() - Duration::from_secs(1);
        assert_eq!(
            stream_to(&b"abc"[..], &mut Counting::default(), 10, past),
            Err(NetError::Timeout)
        );
        // The empty body is a good one.
        let got = stream_to(&b""[..], &mut Counting::default(), 0, far).unwrap();
        assert_eq!(
            (got.bytes, got.sha256),
            (0, <[u8; 32]>::from(Sha256::digest(b"")))
        );
    }

    #[test]
    fn a_download_that_stalls_past_the_budget_times_out_and_leaves_no_file() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut buf = [0_u8; 1024];
                let _ = stream.read(&mut buf);
                let _ =
                    stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 1000\r\n\r\n0123456789");
                let _ = stream.flush();
                std::thread::sleep(Duration::from_secs(5));
            }
        });
        let dir = tempfile::tempdir().unwrap();
        let url = SiteUrl::parse(&format!("http://127.0.0.1:{port}/slow.zip")).unwrap();
        let req = FileRequest {
            purpose: Purpose::Favicon {
                page: url.clone(),
                page_declared: vec![url.clone()],
            },
            url,
            dest: dir.path().join("slow.zip"),
            max_bytes: 4096,
            accept: &["application/zip"],
        };
        let started = Instant::now();
        assert_eq!(
            fetch_to_file_within(&req, "ua", Duration::from_millis(400)),
            Err(NetError::Timeout)
        );
        assert!(started.elapsed() < Duration::from_secs(3));
        assert!(!req.dest.exists(), "the partial file was left");
    }
}
