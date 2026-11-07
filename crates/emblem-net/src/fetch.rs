//! One blocking GET, as R2 allows it: checked by `allowed` before any connection, an ephemeral
//! agent (no connection kept, no cookies), the system's TLS and trust store, an 8 s budget for
//! the whole request, redirects followed by hand and only to the same host, and the body read
//! with `max_bytes` enforced as it comes.

use std::time::{Duration, Instant};

use ureq::tls::{RootCerts, TlsConfig, TlsProvider};

use crate::purpose::{allowed, redirect_allowed};
use crate::{NetError, NetRequest};

/// The most time one request may take, redirects included.
pub const TIMEOUT: Duration = Duration::from_secs(8);
/// The most redirects followed (each one to the same host).
pub const MAX_REDIRECTS: usize = 3;
/// How much is read at a time.
const CHUNK: usize = 16 * 1024;

/// Runs `req` (see the module docs), sending `user_agent`.
pub(crate) fn fetch(req: &NetRequest, user_agent: &str) -> Result<Vec<u8>, NetError> {
    fetch_within(req, user_agent, TIMEOUT)
}

/// `fetch` with a budget of `budget` for the whole request.
fn fetch_within(req: &NetRequest, user_agent: &str, budget: Duration) -> Result<Vec<u8>, NetError> {
    allowed(&req.purpose, &req.url).map_err(|_| NetError::Denied)?;
    let deadline = Instant::now() + budget;
    let accept = req.accept.join(", ");
    let mut url = req.url.clone();
    for _ in 0..=MAX_REDIRECTS {
        let left = deadline
            .checked_duration_since(Instant::now())
            .filter(|d| !d.is_zero())
            .ok_or(NetError::Timeout)?;
        let mut response = agent(left, user_agent)
            .get(url.as_str())
            .header("Accept", accept.as_str())
            .call()
            .map_err(from_ureq)?;
        let status = response.status().as_u16();
        if (300..400).contains(&status) {
            let next = response
                .headers()
                .get("location")
                .and_then(|v| v.to_str().ok())
                .and_then(|location| url.join(location))
                .ok_or(NetError::Status(status))?;
            if !redirect_allowed(&req.purpose, &url, &next) {
                return Err(NetError::Denied);
            }
            url = next;
            continue;
        }
        if !(200..300).contains(&status) {
            return Err(NetError::Status(status));
        }
        return read_capped(response.body_mut().as_reader(), req.max_bytes);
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
    use std::io::{Read as _, Write as _};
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
}
