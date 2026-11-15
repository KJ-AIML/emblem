//! `Purpose` and `allowed`: why a request is made, and the one host rule each purpose has (R2).
//! Pure: no connection is opened here.

use emblem_primitives::{ErrorCode, SiteUrl};

/// Why a request is made. Each purpose has a fixed host rule (`allowed`); there is no request
/// without one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Purpose {
    /// A site icon for a tab that is not private: only a URL the page itself declared
    /// (`page_declared`: its `<link rel="…icon…">` and its own `/favicon.ico`), `http` or
    /// `https`.
    Favicon { page_declared: Vec<SiteUrl> },
    /// The updater's feed and archive: only `https`, only on the feed host set in the blueprint.
    Update { feed_host: String },
    /// The test seam for the updater, and it does not exist in a release build: this variant is
    /// compiled only under `debug_assertions`, so no release binary can name it, whatever the
    /// config or the command line says. It lets a test world's loopback feed (`http://127.0.0.1`,
    /// `http://localhost` or `http://[::1]`, on this one `port`, nothing else) stand in for the
    /// feed host, so `good_update_staged` can run against a `TcpListener`. The real purpose,
    /// `Update`, is https only and is unchanged by it.
    #[cfg(debug_assertions)]
    UpdateTestLoopback { port: u16 },
}

/// The alarm for the release side of the loopback seam (NET-4). In a release build `Purpose` has
/// exactly two variants, and this `match` names exactly those two with no wildcard: a variant that
/// reaches a release build (the seam without its `#[cfg(debug_assertions)]`, or a new purpose added
/// without a decision here) makes the match non-exhaustive, and `cargo build --release` stops. A
/// test cannot prove this: both sides of a `cfg!` comparison are the same cfg. The check is the
/// compiler's, in the profile that matters: `cargo check -p emblem-net --release` runs it, and so
/// does every release build (`cargo xtask bundle`). No CI step builds in release today.
///
/// Adding a purpose is adding it here on purpose, and in `allowed` and `redirect_allowed`.
#[cfg(not(debug_assertions))]
const _RELEASE_HAS_ONLY_THESE_PURPOSES: fn(&Purpose) -> bool = |purpose| match purpose {
    Purpose::Favicon { .. } | Purpose::Update { .. } => true,
};

/// May a request for `purpose` go to `url`? `Err(ErrorCode::EgressDenied)` when not. A URL with
/// credentials or without a host is never allowed.
pub fn allowed(purpose: &Purpose, url: &SiteUrl) -> Result<(), ErrorCode> {
    let web = matches!(url.scheme(), "http" | "https");
    let ok = web
        && !url.has_credentials()
        && url.host_str().is_some_and(|h| !h.is_empty())
        && match purpose {
            Purpose::Favicon { page_declared } => page_declared.contains(url),
            Purpose::Update { feed_host } => {
                url.scheme() == "https"
                    && !feed_host.is_empty()
                    && url
                        .host_str()
                        .is_some_and(|h| h.eq_ignore_ascii_case(feed_host))
            }
            #[cfg(debug_assertions)]
            Purpose::UpdateTestLoopback { port } => {
                url.scheme() == "http"
                    && url.port_or_known_default() == Some(*port)
                    && url
                        .host_str()
                        .is_some_and(|h| matches!(h, "127.0.0.1" | "localhost" | "[::1]"))
            }
        };
    if ok {
        Ok(())
    } else {
        Err(ErrorCode::EgressDenied)
    }
}

/// May a request for `purpose` that went to `from` follow a redirect to `to`? Only to the same
/// host, over `http` or `https`, never from `https` down to `http`, and never with credentials.
/// An `Update` redirect (and the test seam's) must also keep the scheme and the port, and pass
/// `allowed` again.
pub fn redirect_allowed(purpose: &Purpose, from: &SiteUrl, to: &SiteUrl) -> bool {
    let downgrade = from.scheme() == "https" && to.scheme() != "https";
    let same_host = from.host_str().is_some() && from.host_str() == to.host_str();
    let base =
        matches!(to.scheme(), "http" | "https") && !downgrade && !to.has_credentials() && same_host;
    match purpose {
        Purpose::Favicon { .. } => base,
        Purpose::Update { .. } => {
            base && from.scheme() == to.scheme()
                && from.port_or_known_default() == to.port_or_known_default()
                && allowed(purpose, to).is_ok()
        }
        #[cfg(debug_assertions)]
        Purpose::UpdateTestLoopback { .. } => {
            base && from.scheme() == to.scheme()
                && from.port_or_known_default() == to.port_or_known_default()
                && allowed(purpose, to).is_ok()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(s: &str) -> SiteUrl {
        SiteUrl::parse(s).unwrap()
    }

    fn favicon(declared: &[&str]) -> Purpose {
        Purpose::Favicon {
            page_declared: declared.iter().map(|d| url(d)).collect(),
        }
    }

    #[test]
    fn undeclared_favicon_url_is_egress_denied() {
        let p = favicon(&["https://a.test/i.png", "https://a.test/favicon.ico"]);
        assert_eq!(allowed(&p, &url("https://a.test/i.png")), Ok(()));
        assert_eq!(allowed(&p, &url("https://a.test/favicon.ico")), Ok(()));
        // Not declared: another path, another host, another port, another scheme.
        for denied in [
            "https://a.test/other.png",
            "https://tracker.test/i.png",
            "https://a.test:8443/i.png",
            "http://a.test/i.png",
        ] {
            assert_eq!(
                allowed(&p, &url(denied)),
                Err(ErrorCode::EgressDenied),
                "{denied}"
            );
        }
        // Declared but not on the web, or with credentials: still denied.
        let odd = favicon(&["file:///etc/passwd", "https://u:p@a.test/i.png"]);
        assert_eq!(
            allowed(&odd, &url("file:///etc/passwd")),
            Err(ErrorCode::EgressDenied)
        );
        assert_eq!(
            allowed(&odd, &url("https://u:p@a.test/i.png")),
            Err(ErrorCode::EgressDenied)
        );
        // Nothing declared, nothing allowed.
        assert_eq!(
            allowed(&favicon(&[]), &url("https://a.test/favicon.ico")),
            Err(ErrorCode::EgressDenied)
        );
    }

    #[test]
    fn other_purpose_host_denied() {
        let update = Purpose::Update {
            feed_host: "updates.emblem.test".to_owned(),
        };
        assert_eq!(
            allowed(&update, &url("https://updates.emblem.test/feed.json")),
            Ok(())
        );
        assert_eq!(
            allowed(&update, &url("https://UPDATES.emblem.test/a.zip")),
            Ok(())
        );
        for denied in [
            // Another host, a lookalike, a subdomain, plain http.
            "https://evil.test/feed.json",
            "https://updates.emblem.test.evil.test/feed.json",
            "https://cdn.updates.emblem.test/feed.json",
            "http://updates.emblem.test/feed.json",
        ] {
            assert_eq!(
                allowed(&update, &url(denied)),
                Err(ErrorCode::EgressDenied),
                "{denied}"
            );
        }
        // An empty feed host allows nothing.
        let none = Purpose::Update {
            feed_host: String::new(),
        };
        assert_eq!(
            allowed(&none, &url("https://updates.emblem.test/")),
            Err(ErrorCode::EgressDenied)
        );
        // A favicon URL is no update, and an update URL no favicon.
        let fav = favicon(&["https://a.test/i.png"]);
        assert_eq!(
            allowed(&fav, &url("https://updates.emblem.test/feed.json")),
            Err(ErrorCode::EgressDenied)
        );
        assert_eq!(
            allowed(&update, &url("https://a.test/i.png")),
            Err(ErrorCode::EgressDenied)
        );
    }

    #[test]
    fn redirects_stay_on_the_host_and_never_downgrade() {
        let fav = favicon(&["https://a.test/i.png"]);
        let from = url("https://a.test/i.png");
        assert!(redirect_allowed(
            &fav,
            &from,
            &url("https://a.test/other.png")
        ));
        assert!(redirect_allowed(
            &fav,
            &from,
            &url("https://a.test:8443/i.png")
        ));
        assert!(!redirect_allowed(&fav, &from, &url("https://b.test/i.png")));
        assert!(!redirect_allowed(&fav, &from, &url("http://a.test/i.png")));
        assert!(!redirect_allowed(
            &fav,
            &from,
            &url("https://u:p@a.test/i.png")
        ));
        assert!(!redirect_allowed(&fav, &from, &url("file:///a.test/i.png")));
        let plain = url("http://a.test/i.png");
        assert!(redirect_allowed(&fav, &plain, &url("https://a.test/i.png")));
    }

    #[test]
    fn an_update_redirect_keeps_scheme_host_and_port_and_its_purpose() {
        let update = Purpose::Update {
            feed_host: "updates.emblem.test".to_owned(),
        };
        let from = url("https://updates.emblem.test/feed.json");
        assert!(redirect_allowed(
            &update,
            &from,
            &url("https://updates.emblem.test/v2/feed.json")
        ));
        assert!(redirect_allowed(
            &update,
            &from,
            &url("https://UPDATES.emblem.test:443/x")
        ));
        for denied in [
            "https://updates.emblem.test:8443/feed.json",
            "https://cdn.emblem.test/feed.json",
            "http://updates.emblem.test/feed.json",
        ] {
            assert!(!redirect_allowed(&update, &from, &url(denied)), "{denied}");
        }
    }
    /// R2 for the updater, on the production function with the seam closed: `Purpose::Update` is
    /// https only and the feed host only, and plain http to loopback is `EgressDenied` for it in
    /// every build, a release one included (`cargo test --release` runs this very test).
    #[test]
    fn update_over_http_to_loopback_is_denied() {
        for feed_host in ["127.0.0.1", "localhost", "updates.emblem.test"] {
            let update = Purpose::Update {
                feed_host: feed_host.to_owned(),
            };
            for denied in [
                "http://127.0.0.1/appcast.json",
                "http://127.0.0.1:8123/appcast.json",
                "http://localhost:8123/appcast.json",
                "http://[::1]:8123/appcast.json",
                "http://updates.emblem.test/appcast.json",
            ] {
                assert_eq!(
                    allowed(&update, &url(denied)),
                    Err(ErrorCode::EgressDenied),
                    "{feed_host} {denied}"
                );
            }
        }
        // An https address to the feed host is what it allows, and loopback over https is allowed
        // only when it is the feed host itself.
        let local = Purpose::Update {
            feed_host: "127.0.0.1".to_owned(),
        };
        assert_eq!(
            allowed(&local, &url("https://127.0.0.1/appcast.json")),
            Ok(())
        );
        // A redirect from https to http is never followed, for any purpose.
        assert!(!redirect_allowed(
            &local,
            &url("https://127.0.0.1/a"),
            &url("http://127.0.0.1/a")
        ));
    }

    /// The debug side of the seam: the variant exists, so the updater's tests can run against a
    /// loopback feed. The release side is not a test (a `cfg!` compared with the same cfg proves
    /// nothing, NET-4): it is `_RELEASE_HAS_ONLY_THESE_PURPOSES`, an exhaustive `match` that only
    /// compiles in a release build while `Purpose` has no other variant than `Favicon` and
    /// `Update`.
    #[cfg(debug_assertions)]
    #[test]
    fn the_loopback_seam_exists_in_a_debug_build() {
        let seam = Purpose::UpdateTestLoopback { port: 1 };
        assert_eq!(
            allowed(&seam, &url("http://127.0.0.1:1/appcast.json")),
            Ok(())
        );
    }

    #[cfg(debug_assertions)]
    #[test]
    fn the_test_seam_allows_http_to_this_one_loopback_port_and_nothing_else() {
        let seam = Purpose::UpdateTestLoopback { port: 8123 };
        for ok in [
            "http://127.0.0.1:8123/appcast.json",
            "http://localhost:8123/Emblem.zip",
            "http://[::1]:8123/x",
        ] {
            assert_eq!(allowed(&seam, &url(ok)), Ok(()), "{ok}");
        }
        for denied in [
            // Another port, https, another host, a lookalike, credentials, a file.
            "http://127.0.0.1:8124/appcast.json",
            "http://127.0.0.1/appcast.json",
            "https://127.0.0.1:8123/appcast.json",
            "http://updates.emblem.test:8123/appcast.json",
            "http://127.0.0.1.evil.test:8123/appcast.json",
            "http://u:p@127.0.0.1:8123/appcast.json",
            "file:///etc/passwd",
        ] {
            assert_eq!(
                allowed(&seam, &url(denied)),
                Err(ErrorCode::EgressDenied),
                "{denied}"
            );
        }
        // A redirect stays on the same host and port.
        let from = url("http://127.0.0.1:8123/appcast.json");
        assert!(redirect_allowed(
            &seam,
            &from,
            &url("http://127.0.0.1:8123/v2")
        ));
        assert!(!redirect_allowed(
            &seam,
            &from,
            &url("http://localhost:8123/v2")
        ));
        assert!(!redirect_allowed(
            &seam,
            &from,
            &url("http://127.0.0.1:9/v2")
        ));
        // The favicon purpose is not the seam: a declared http URL is a favicon's, not an update's.
        assert_eq!(
            allowed(
                &Purpose::Update {
                    feed_host: "127.0.0.1".to_owned()
                },
                &url("http://127.0.0.1:8123/appcast.json")
            ),
            Err(ErrorCode::EgressDenied)
        );
    }
}
