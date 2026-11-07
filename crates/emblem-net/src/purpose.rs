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
}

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
        };
    if ok {
        Ok(())
    } else {
        Err(ErrorCode::EgressDenied)
    }
}

/// May a request for `purpose` that went to `from` follow a redirect to `to`? Only to the same
/// host, over `http` or `https`, never from `https` down to `http`, and never with credentials.
/// An `Update` redirect must also keep the scheme and the port, and pass `allowed` again.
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
}
