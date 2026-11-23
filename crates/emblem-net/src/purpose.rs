//! `Purpose` and `allowed`: why a request is made, and the one host rule each purpose has (R2).
//! Pure: no connection is opened here.

use std::net::{IpAddr, Ipv4Addr};

use emblem_primitives::{ErrorCode, SiteUrl};

/// Why a request is made. Each purpose has a fixed host rule (`allowed`); there is no request
/// without one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Purpose {
    /// A site icon for a tab that is not private: only a URL the page itself declared
    /// (`page_declared`: its `<link rel="…icon…">` and its own `/favicon.ico`), `http` or
    /// `https`, and only one that suits the page (`page`, the page that declared them; its
    /// scheme, host and port are all that is used):
    ///
    /// - mixed content: a page on `https` gets only `https` icons, so a page cannot make the
    ///   browser send a plain-http request that the page itself could not (a redirect keeps the
    ///   rule: it is never followed down from `https`);
    /// - a host that is a literal address that is not the public internet's (loopback, private:
    ///   RFC 1918, shared 100.64.0.0/10 and ULA, link-local, unspecified, and `localhost` and
    ///   `*.localhost`) is refused unless the page is on the same kind of address. A page on
    ///   `127.0.0.1` may use a `127.0.0.1` icon (the test worlds and the bench fixtures are on
    ///   it), a page on a LAN address one on the LAN, and no public page can make the browser ask
    ///   `127.0.0.1:631` or `169.254.169.254`.
    ///
    /// **Not caught:** a host NAME that points at a private address (`nas.corp.test`, or a public
    /// name an attacker's DNS answers with `192.168.0.1`). `allowed` is pure and has no resolver,
    /// by design (R2: the rule is decided before any lookup); resolving here would be a network
    /// request of its own, and one that the connection later made might not agree with (rebinding).
    /// The request is a GET with no cookies whose answer is parsed as an image and thrown away.
    Favicon {
        page: SiteUrl,
        page_declared: Vec<SiteUrl>,
    },
    /// The updater's feed and archive: only `https`, only on the feed host set in the blueprint,
    /// with no query or fragment. A redirect may stay on the feed host or go to one of
    /// `asset_hosts` (the blueprint's `UPDATE_ASSET_HOSTS`, GitHub's download CDN: ADR-008), and
    /// only by the rule of `follow_update_redirect`.
    Update {
        feed_host: String,
        asset_hosts: &'static [&'static str],
    },
    /// The test seam for the updater, and it does not exist in a release build: this variant is
    /// compiled only under `debug_assertions`, so no release binary can name it, whatever the
    /// config or the command line says. It lets a test world's loopback feed (`http://127.0.0.1`,
    /// `http://localhost` or `http://[::1]`, on this one `port`, nothing else) stand in for the
    /// feed host, so `good_update_staged` can run against a `TcpListener`. The real purpose,
    /// `Update`, is https only and is unchanged by it.
    ///
    /// `asset_hosts` stand in for the CDN the same way: loopback names (`localhost`) a redirect may
    /// go to, over http and on the same `port`, by the same rule as the real purpose's.
    #[cfg(debug_assertions)]
    UpdateTestLoopback {
        port: u16,
        asset_hosts: &'static [&'static str],
    },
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
            Purpose::Favicon {
                page,
                page_declared,
            } => page_declared.contains(url) && icon_suits_page(page, url),
            Purpose::Update { feed_host, .. } => {
                url.scheme() == "https"
                    && !feed_host.is_empty()
                    && !url.as_str().contains(['?', '#'])
                    && url
                        .host_str()
                        .is_some_and(|h| h.eq_ignore_ascii_case(feed_host))
            }
            #[cfg(debug_assertions)]
            Purpose::UpdateTestLoopback { port, .. } => {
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

/// How far a host is from the public internet, by what the URL says (nothing is resolved).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reach {
    /// A name, or an address that is routed on the public internet.
    Public,
    Loopback,
    /// RFC 1918, the shared address space (100.64.0.0/10) and the unique local range (fc00::/7).
    Private,
    LinkLocal,
    /// `0.0.0.0`, `0.0.0.0/8` and `::`.
    Unspecified,
}

fn reach_of_v4(ip: Ipv4Addr) -> Reach {
    let [first, second, ..] = ip.octets();
    if ip.is_loopback() {
        Reach::Loopback
    } else if ip.is_unspecified() || first == 0 {
        Reach::Unspecified
    } else if ip.is_private() || (first == 100 && (64..128).contains(&second)) {
        Reach::Private
    } else if ip.is_link_local() {
        Reach::LinkLocal
    } else {
        Reach::Public
    }
}

/// The reach of `url`'s host: a literal address by its range (an IPv4 address inside an IPv6 one
/// by the IPv4 range; the URL parser has already written `0x7f.1` and `2130706433` as `127.0.0.1`),
/// `localhost` and `*.localhost` as loopback, and any other name as public (no name is resolved).
fn reach_of(url: &SiteUrl) -> Reach {
    let Some(host) = url.host_str() else {
        return Reach::Public;
    };
    let bare = host
        .strip_prefix('[')
        .and_then(|h| h.strip_suffix(']'))
        .unwrap_or(host);
    match bare.parse::<IpAddr>() {
        Ok(IpAddr::V4(ip)) => reach_of_v4(ip),
        Ok(IpAddr::V6(ip)) => match ip.to_ipv4_mapped() {
            Some(v4) => reach_of_v4(v4),
            None if ip.is_loopback() => Reach::Loopback,
            None if ip.is_unspecified() => Reach::Unspecified,
            None if ip.is_unique_local() => Reach::Private,
            None if ip.is_unicast_link_local() => Reach::LinkLocal,
            None => Reach::Public,
        },
        Err(_) => {
            let name = host.trim_end_matches('.').to_ascii_lowercase();
            if name == "localhost" || name.ends_with(".localhost") {
                Reach::Loopback
            } else {
                Reach::Public
            }
        }
    }
}

/// Does the icon at `icon` suit the page `page` that declared it (see `Purpose::Favicon`)?
fn icon_suits_page(page: &SiteUrl, icon: &SiteUrl) -> bool {
    if page.scheme() == "https" && icon.scheme() != "https" {
        return false;
    }
    match reach_of(icon) {
        Reach::Public => true,
        kind => reach_of(page) == kind,
    }
}

/// May a request for `purpose` that went to `from` follow a redirect to `to`? Only to the same
/// host, over `http` or `https`, never from `https` down to `http`, and never with credentials. A
/// `Favicon` redirect must also suit the page like the first address did (`icon_suits_page`).
/// An `Update` redirect (and the test seam's) is `follow_update_redirect`'s decision for a `302`
/// from `from` (as a first hop): the feed host on the same port, or an asset host (ADR-008).
pub fn redirect_allowed(purpose: &Purpose, from: &SiteUrl, to: &SiteUrl) -> bool {
    if let Some(rule) = UpdateRedirects::of(purpose, from) {
        let visited = [from.clone()];
        return follow_update_redirect(&rule, from, &visited, 302, Some(to.as_str())).is_ok();
    }
    let downgrade = from.scheme() == "https" && to.scheme() != "https";
    let same_host = from.host_str().is_some() && from.host_str() == to.host_str();
    let base =
        matches!(to.scheme(), "http" | "https") && !downgrade && !to.has_credentials() && same_host;
    match purpose {
        Purpose::Favicon { page, .. } => base && icon_suits_page(page, to),
        // Answered above.
        Purpose::Update { .. } => false,
        #[cfg(debug_assertions)]
        Purpose::UpdateTestLoopback { .. } => false,
    }
}

/// The redirect statuses an update request may follow. `303` (turn the request into another GET
/// elsewhere), `300`, `304`, `305` and the rest are refused: GitHub answers a release asset with
/// `302`.
pub const UPDATE_REDIRECT_STATUSES: [u16; 4] = [301, 302, 307, 308];

/// How an update request may be redirected (ADR-008): the one table, built from the purpose and
/// the first address (`UpdateRedirects::of`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateRedirects<'a> {
    /// The only scheme: `https` (`http` for the debug-only loopback seam).
    pub scheme: &'static str,
    /// The feed's host: a hop may come back to it, on `feed_port`, with no query.
    pub feed_host: &'a str,
    pub feed_port: Option<u16>,
    /// The CDN's names, matched whole (ASCII case aside), never as a suffix.
    pub asset_hosts: &'a [&'a str],
    /// The only port on an asset host: 443 (the seam's own port in a test).
    pub asset_port: Option<u16>,
    /// The most redirects followed for one request.
    pub max_hops: usize,
}

impl<'a> UpdateRedirects<'a> {
    /// The table for a request under `purpose` that started at `start`; `None` for a purpose that
    /// is not the updater's (its redirects keep the old same-host rule, `redirect_allowed`).
    pub fn of(purpose: &'a Purpose, start: &'a SiteUrl) -> Option<UpdateRedirects<'a>> {
        match purpose {
            Purpose::Favicon { .. } => None,
            Purpose::Update {
                feed_host,
                asset_hosts,
            } => Some(UpdateRedirects {
                scheme: "https",
                feed_host,
                feed_port: start.port_or_known_default(),
                asset_hosts,
                asset_port: Some(443),
                max_hops: crate::fetch::MAX_REDIRECTS,
            }),
            #[cfg(debug_assertions)]
            Purpose::UpdateTestLoopback { port, asset_hosts } => Some(UpdateRedirects {
                scheme: "http",
                feed_host: start.host_str().unwrap_or_default(),
                feed_port: Some(*port),
                asset_hosts,
                asset_port: Some(*port),
                max_hops: crate::fetch::MAX_REDIRECTS,
            }),
        }
    }
}

/// Why an update redirect was not followed. Every one is `ErrorCode::EgressDenied` (`code`), and
/// nothing is fetched from the target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RedirectDenied {
    /// The status is not one of `UPDATE_REDIRECT_STATUSES`.
    NotARedirect(u16),
    /// No `Location`, or one that is not text.
    NoLocation,
    /// A `Location` that is not an address (or not one on the web).
    BadLocation,
    /// From `https` down to `http`.
    Downgrade,
    /// Another scheme than the purpose's.
    WrongScheme,
    /// A user name or a password in the target: it would be sent as credentials.
    Credentials,
    /// A fragment, or a query on the feed's own host.
    QueryOrFragment,
    /// A host that is neither the feed's nor one of the asset hosts.
    HostNotAllowed,
    /// The right host on another port.
    WrongPort,
    /// More than `max_hops` redirects.
    TooManyHops,
    /// The target was already asked for in this request.
    Loop,
}

impl RedirectDenied {
    /// Always `EgressDenied` (R2).
    pub fn code(self) -> ErrorCode {
        ErrorCode::EgressDenied
    }

    /// One fixed sentence for a log or a test, never text from the server.
    pub fn message(self) -> &'static str {
        match self {
            RedirectDenied::NotARedirect(_) => {
                "update redirect refused: only 301, 302, 307 and 308 are followed"
            }
            RedirectDenied::NoLocation => "update redirect refused: no Location",
            RedirectDenied::BadLocation => {
                "update redirect refused: the Location is not an address"
            }
            RedirectDenied::Downgrade => "update redirect refused: https down to http",
            RedirectDenied::WrongScheme => "update redirect refused: not https",
            RedirectDenied::Credentials => {
                "update redirect refused: the target carries credentials"
            }
            RedirectDenied::QueryOrFragment => {
                "update redirect refused: a fragment, or a query on the feed's host"
            }
            RedirectDenied::HostNotAllowed => {
                "update redirect refused: the host is not the feed's or an allowed asset host"
            }
            RedirectDenied::WrongPort => "update redirect refused: another port",
            RedirectDenied::TooManyHops => "update redirect refused: too many redirects",
            RedirectDenied::Loop => "update redirect refused: a redirect loop",
        }
    }
}

/// The one decision for a redirect of an update request (ADR-008): the response at `from` said
/// `status` with `location`; `visited` is every address already asked for in this request, the
/// first one included (so `visited.len() - 1` redirects were followed). `Ok` is the next address
/// to ask; it may be:
///
/// - on the feed's host: `rule.scheme`, the feed's port, no query or fragment (GitHub's
///   `releases/latest/download/…` to `releases/download/<tag>/…`);
/// - on one of `rule.asset_hosts`, compared whole: `rule.scheme`, `rule.asset_port`, no fragment
///   (a query is the CDN's own signed token, and is allowed there only).
///
/// Never with credentials, never down from https, never past `rule.max_hops`, never to an address
/// already asked. A relative `Location` is read against `from` and judged as the result.
pub fn follow_update_redirect(
    rule: &UpdateRedirects<'_>,
    from: &SiteUrl,
    visited: &[SiteUrl],
    status: u16,
    location: Option<&str>,
) -> Result<SiteUrl, RedirectDenied> {
    if !UPDATE_REDIRECT_STATUSES.contains(&status) {
        return Err(RedirectDenied::NotARedirect(status));
    }
    if visited.len() > rule.max_hops {
        return Err(RedirectDenied::TooManyHops);
    }
    let location = location
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .ok_or(RedirectDenied::NoLocation)?;
    let to = from.join(location).ok_or(RedirectDenied::BadLocation)?;
    if !matches!(to.scheme(), "http" | "https") {
        return Err(RedirectDenied::BadLocation);
    }
    if from.scheme() == "https" && to.scheme() != "https" {
        return Err(RedirectDenied::Downgrade);
    }
    if to.scheme() != rule.scheme {
        return Err(RedirectDenied::WrongScheme);
    }
    if to.has_credentials() {
        return Err(RedirectDenied::Credentials);
    }
    let host = to.host_str().unwrap_or_default();
    let text = to.as_str();
    if host.is_empty() {
        return Err(RedirectDenied::BadLocation);
    }
    if !rule.feed_host.is_empty() && host.eq_ignore_ascii_case(rule.feed_host) {
        if text.contains(['?', '#']) {
            return Err(RedirectDenied::QueryOrFragment);
        }
        if to.port_or_known_default() != rule.feed_port {
            return Err(RedirectDenied::WrongPort);
        }
    } else if rule
        .asset_hosts
        .iter()
        .any(|allowed| !allowed.is_empty() && host.eq_ignore_ascii_case(allowed))
    {
        if text.contains('#') {
            return Err(RedirectDenied::QueryOrFragment);
        }
        if to.port_or_known_default() != rule.asset_port {
            return Err(RedirectDenied::WrongPort);
        }
    } else {
        return Err(RedirectDenied::HostNotAllowed);
    }
    if visited.contains(&to) {
        return Err(RedirectDenied::Loop);
    }
    Ok(to)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(s: &str) -> SiteUrl {
        SiteUrl::parse(s).unwrap()
    }

    fn favicon(declared: &[&str]) -> Purpose {
        icons_of("https://a.test/", declared)
    }

    /// The icon purpose of a page at `page` that declared `declared`.
    fn icons_of(page: &str, declared: &[&str]) -> Purpose {
        Purpose::Favicon {
            page: url(page),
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

    /// NET-5, mixed content: a page on https gets only https icons, so an https page cannot make
    /// the browser send a plain-http request. A page on http may use either.
    #[test]
    fn an_https_page_gets_only_https_icons() {
        let both = ["https://cdn.test/i.png", "http://cdn.test/i.png"];
        let secure = icons_of("https://a.test/", &both);
        assert_eq!(allowed(&secure, &url(both[0])), Ok(()));
        assert_eq!(
            allowed(&secure, &url(both[1])),
            Err(ErrorCode::EgressDenied)
        );
        // Its own `/favicon.ico` over plain http is no exception, and nor is a declared port.
        for http in ["http://a.test/favicon.ico", "http://a.test:8080/i.png"] {
            let p = icons_of("https://a.test/", &[http]);
            assert_eq!(
                allowed(&p, &url(http)),
                Err(ErrorCode::EgressDenied),
                "{http}"
            );
        }
        // A page on http may take either, and https from an https page on another port too.
        let plain = icons_of("http://a.test/", &both);
        assert_eq!(allowed(&plain, &url(both[0])), Ok(()));
        assert_eq!(allowed(&plain, &url(both[1])), Ok(()));
        let other_port = icons_of("https://a.test:8443/", &["https://a.test/i.png"]);
        assert_eq!(allowed(&other_port, &url("https://a.test/i.png")), Ok(()));
    }

    /// NET-5: an address that is not the public internet's (loopback, private, link-local,
    /// unspecified) is refused as an icon host unless the page is on such an address itself.
    #[test]
    fn a_page_cannot_make_the_browser_ask_a_non_public_address() {
        let non_public = [
            "127.0.0.1",
            "127.255.255.254",
            "[::1]",
            "localhost",
            "icons.localhost",
            "10.0.0.1",
            "172.16.0.1",
            "172.31.255.255",
            "192.168.0.1",
            "100.64.0.1",
            "[fd00::1]",
            "[fc00::1]",
            "169.254.169.254",
            "[fe80::1]",
            "0.0.0.0",
            "[::]",
            // The address in another notation, and an IPv4 address inside an IPv6 one.
            "0x7f.1",
            "2130706433",
            "0177.0.0.1",
            "[::ffff:127.0.0.1]",
            "[::ffff:192.168.0.1]",
        ];
        for host in non_public {
            for (scheme, page) in [("https", "https://a.test/"), ("http", "http://a.test/")] {
                let icon = format!("{scheme}://{host}:8080/i.png");
                let p = icons_of(page, &[icon.as_str()]);
                assert_eq!(
                    allowed(&p, &url(&icon)),
                    Err(ErrorCode::EgressDenied),
                    "{page} -> {icon}"
                );
            }
        }
        // The public internet's addresses are no different from a name.
        for host in [
            "93.184.216.34",
            "172.32.0.1",
            "172.15.255.255",
            "100.128.0.1",
            "[2606:4700::1]",
            "cdn.test",
            // A name is not resolved here, so a name for a private address is not caught.
            "internal.corp.test",
        ] {
            let icon = format!("https://{host}/i.png");
            let p = icons_of("https://a.test/", &[icon.as_str()]);
            assert_eq!(allowed(&p, &url(&icon)), Ok(()), "{icon}");
        }
    }

    /// NET-5: a page that is on a non-public address may use an icon on the same kind of address
    /// (the test worlds and the bench fixtures are on `127.0.0.1`), but not another kind.
    #[test]
    fn a_page_on_a_non_public_address_may_use_the_same_kind() {
        for (page, icon) in [
            (
                "http://127.0.0.1:8000/",
                "http://127.0.0.1:8000/favicon.ico",
            ),
            ("http://127.0.0.1:8000/", "http://127.0.0.1:9000/i.png"),
            ("http://localhost:8000/", "http://127.0.0.1:8000/i.png"),
            ("http://127.0.0.1:8000/", "http://[::1]:8000/i.png"),
            ("https://127.0.0.1:8443/", "https://127.0.0.1:8443/i.png"),
            ("http://192.168.1.5/", "http://10.0.0.7:8080/i.png"),
            ("http://[fd00::1]/", "http://192.168.1.5/i.png"),
            ("http://169.254.1.1/", "http://[fe80::1]/i.png"),
            ("http://0.0.0.0:8000/", "http://0.0.0.0:8000/i.png"),
            // And a public icon from a page on a non-public address, as ever.
            ("http://127.0.0.1:8000/", "https://cdn.test/i.png"),
            ("http://192.168.1.5/", "http://cdn.test/i.png"),
        ] {
            let p = icons_of(page, &[icon]);
            assert_eq!(allowed(&p, &url(icon)), Ok(()), "{page} -> {icon}");
        }
        for (page, icon) in [
            ("http://127.0.0.1:8000/", "http://192.168.0.1/i.png"),
            ("http://127.0.0.1:8000/", "http://169.254.169.254/i.png"),
            ("http://192.168.1.5/", "http://127.0.0.1:631/i.png"),
            ("http://192.168.1.5/", "http://169.254.169.254/i.png"),
            ("http://169.254.1.1/", "http://10.0.0.1/i.png"),
            ("http://localhost:8000/", "http://192.168.0.1/i.png"),
            // A page on a name that points somewhere private is a public page here.
            ("http://nas.corp.test/", "http://192.168.0.1/i.png"),
            // The scheme rule still holds for such a page.
            ("https://127.0.0.1:8443/", "http://127.0.0.1:8443/i.png"),
        ] {
            let p = icons_of(page, &[icon]);
            assert_eq!(
                allowed(&p, &url(icon)),
                Err(ErrorCode::EgressDenied),
                "{page} -> {icon}"
            );
        }
    }

    /// NET-5: a redirect keeps the rule. It stays on the host (so the address kind cannot change),
    /// and the target is checked against the page like the first address was.
    #[test]
    fn a_favicon_redirect_keeps_the_page_rule() {
        let https_page = icons_of("https://a.test/", &["https://a.test/i.png"]);
        let from = url("https://a.test/i.png");
        assert!(redirect_allowed(
            &https_page,
            &from,
            &url("https://a.test/j.png")
        ));
        assert!(!redirect_allowed(
            &https_page,
            &from,
            &url("http://a.test/j.png")
        ));
        // The rule is asked of the target itself, not only of the downgrade: a start that was not
        // https (which `allowed` would not have let through) is not followed to http either.
        assert!(!redirect_allowed(
            &https_page,
            &url("http://a.test/i.png"),
            &url("http://a.test/j.png")
        ));
        // Same for a non-public address a public page was somehow already on.
        let public = icons_of("http://a.test/", &["http://192.168.0.1/i.png"]);
        assert!(!redirect_allowed(
            &public,
            &url("http://192.168.0.1/i.png"),
            &url("http://192.168.0.1/j.png")
        ));
        let local = icons_of("http://192.168.0.2/", &["http://192.168.0.1/i.png"]);
        assert!(redirect_allowed(
            &local,
            &url("http://192.168.0.1/i.png"),
            &url("http://192.168.0.1/j.png")
        ));
        // Another host is still refused for every page.
        assert!(!redirect_allowed(
            &local,
            &url("http://192.168.0.1/i.png"),
            &url("http://127.0.0.1/i.png")
        ));
    }

    #[test]
    fn other_purpose_host_denied() {
        let update = Purpose::Update {
            feed_host: "updates.emblem.test".to_owned(),
            asset_hosts: &[],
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
            asset_hosts: &[],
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
            asset_hosts: &[],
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
                asset_hosts: &[],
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
            asset_hosts: &[],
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
        let seam = Purpose::UpdateTestLoopback {
            port: 1,
            asset_hosts: &[],
        };
        assert_eq!(
            allowed(&seam, &url("http://127.0.0.1:1/appcast.json")),
            Ok(())
        );
    }

    #[cfg(debug_assertions)]
    #[test]
    fn the_test_seam_allows_http_to_this_one_loopback_port_and_nothing_else() {
        let seam = Purpose::UpdateTestLoopback {
            port: 8123,
            asset_hosts: &[],
        };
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
                    feed_host: "127.0.0.1".to_owned(),
                    asset_hosts: &[],
                },
                &url("http://127.0.0.1:8123/appcast.json")
            ),
            Err(ErrorCode::EgressDenied)
        );
    }

    const CDN: &[&str] = &[
        "release-assets.githubusercontent.com",
        "objects.githubusercontent.com",
        "github-releases.githubusercontent.com",
    ];

    fn github() -> Purpose {
        Purpose::Update {
            feed_host: "github.com".to_owned(),
            asset_hosts: CDN,
        }
    }

    /// ADR-008, the redirect decision as a table: what GitHub Releases does is followed, and every
    /// other shape is refused with its own reason, each `EgressDenied`.
    #[test]
    fn the_update_redirect_decision_table() {
        let purpose = github();
        let start = url("https://github.com/KJ-AIML/emblem/releases/latest/download/appcast.json");
        let rule = UpdateRedirects::of(&purpose, &start).unwrap();
        let tag = url("https://github.com/KJ-AIML/emblem/releases/download/v0.1.0/appcast.json");
        let cdn = "https://release-assets.githubusercontent.com/github-production-release-asset/1/2?sp=r&sv=2018&sig=abc";
        let one = |from: &SiteUrl, status: u16, location: Option<&str>| {
            follow_update_redirect(&rule, from, std::slice::from_ref(&start), status, location)
        };
        // Followed: the same-host hop to the tag, then each CDN name (with its signed query).
        assert_eq!(one(&start, 302, Some(tag.as_str())), Ok(tag.clone()));
        for host in CDN {
            let to = format!("https://{host}/asset/1?token=x");
            assert_eq!(one(&tag, 302, Some(&to)), Ok(url(&to)), "{host}");
        }
        for status in UPDATE_REDIRECT_STATUSES {
            assert_eq!(one(&tag, status, Some(cdn)), Ok(url(cdn)), "{status}");
        }
        // Case and an explicit :443 are the same address.
        assert!(
            one(
                &tag,
                302,
                Some("https://Release-Assets.GitHubUserContent.com:443/a")
            )
            .is_ok()
        );
        // A relative Location is read against the current address and judged as the result.
        assert_eq!(
            one(
                &start,
                302,
                Some("/KJ-AIML/emblem/releases/download/v0.1.0/appcast.json")
            ),
            Ok(tag.clone())
        );
        let on_cdn = url("https://release-assets.githubusercontent.com/a/b");
        assert_eq!(
            one(&on_cdn, 302, Some("c?x=1")),
            Ok(url("https://release-assets.githubusercontent.com/a/c?x=1"))
        );
        // Refused, each for its reason.
        let refused: &[(u16, Option<&str>, RedirectDenied)] = &[
            (
                302,
                Some("https://release-assets.githubusercontent.com.evil.example/a"),
                RedirectDenied::HostNotAllowed,
            ),
            (
                302,
                Some("https://evilgithubusercontent.com/a"),
                RedirectDenied::HostNotAllowed,
            ),
            (
                302,
                Some("https://x.release-assets.githubusercontent.com/a"),
                RedirectDenied::HostNotAllowed,
            ),
            (
                302,
                Some("https://githubusercontent.com/a"),
                RedirectDenied::HostNotAllowed,
            ),
            (
                302,
                Some("https://raw.githubusercontent.com/a"),
                RedirectDenied::HostNotAllowed,
            ),
            (
                302,
                Some("https://release-assets.githubusercontent.com./a"),
                RedirectDenied::HostNotAllowed,
            ),
            (
                302,
                Some("https://api.github.com/a"),
                RedirectDenied::HostNotAllowed,
            ),
            (
                302,
                Some("https://185.199.108.133/a"),
                RedirectDenied::HostNotAllowed,
            ),
            (
                302,
                Some("https://[2606:50c0:8000::154]/a"),
                RedirectDenied::HostNotAllowed,
            ),
            (
                302,
                Some("https://127.0.0.1/a"),
                RedirectDenied::HostNotAllowed,
            ),
            // IDN look-alikes: a Cyrillic "е" and a dotless "ı" become punycode, never the name.
            (
                302,
                Some("https://r\u{0435}lease-assets.githubusercontent.com/a"),
                RedirectDenied::HostNotAllowed,
            ),
            (
                302,
                Some("https://release-assets.g\u{0131}thubusercontent.com/a"),
                RedirectDenied::HostNotAllowed,
            ),
            (
                302,
                Some("http://release-assets.githubusercontent.com/a"),
                RedirectDenied::Downgrade,
            ),
            (
                302,
                Some("https://release-assets.githubusercontent.com:8443/a"),
                RedirectDenied::WrongPort,
            ),
            (
                302,
                Some("https://github.com:8443/a"),
                RedirectDenied::WrongPort,
            ),
            (
                302,
                Some("https://user:pw@release-assets.githubusercontent.com/a"),
                RedirectDenied::Credentials,
            ),
            (
                302,
                Some("https://token@release-assets.githubusercontent.com/a"),
                RedirectDenied::Credentials,
            ),
            (
                302,
                Some("https://release-assets.githubusercontent.com/a#x"),
                RedirectDenied::QueryOrFragment,
            ),
            (
                302,
                Some("https://github.com/x?y=1"),
                RedirectDenied::QueryOrFragment,
            ),
            (
                302,
                Some("https://github.com/x#y"),
                RedirectDenied::QueryOrFragment,
            ),
            (302, Some("file:///etc/passwd"), RedirectDenied::BadLocation),
            (
                302,
                Some("ftp://release-assets.githubusercontent.com/a"),
                RedirectDenied::BadLocation,
            ),
            (302, None, RedirectDenied::NoLocation),
            (302, Some(""), RedirectDenied::NoLocation),
            (302, Some("   "), RedirectDenied::NoLocation),
            (303, Some(cdn), RedirectDenied::NotARedirect(303)),
            (300, Some(cdn), RedirectDenied::NotARedirect(300)),
            (304, Some(cdn), RedirectDenied::NotARedirect(304)),
            (305, Some(cdn), RedirectDenied::NotARedirect(305)),
            (200, Some(cdn), RedirectDenied::NotARedirect(200)),
        ];
        for (status, location, why) in refused {
            let got = one(&tag, *status, *location);
            assert_eq!(got, Err(*why), "{status} {location:?}");
            assert_eq!(why.code(), ErrorCode::EgressDenied);
            assert!(why.message().starts_with("update redirect refused"));
        }
        // A plain-http start (the seam's shape) under the real purpose is still not https.
        let plain = url("http://github.com/a");
        assert_eq!(
            one(&plain, 302, Some("http://github.com/b")),
            Err(RedirectDenied::WrongScheme)
        );
        // Three hops are followed, the fourth is refused.
        let hop = |n: usize| url(&format!("https://release-assets.githubusercontent.com/{n}"));
        let mut visited = vec![start.clone()];
        let mut from = start.clone();
        for n in 1..=3 {
            let next = follow_update_redirect(&rule, &from, &visited, 302, Some(hop(n).as_str()));
            assert_eq!(next, Ok(hop(n)), "hop {n}");
            visited.push(hop(n));
            from = hop(n);
        }
        assert_eq!(
            follow_update_redirect(&rule, &from, &visited, 302, Some(hop(4).as_str())),
            Err(RedirectDenied::TooManyHops)
        );
        // A loop: back to an address already asked, the start included.
        let visited = vec![start.clone(), tag.clone()];
        assert_eq!(
            follow_update_redirect(&rule, &tag, &visited, 302, Some(start.as_str())),
            Err(RedirectDenied::Loop)
        );
        assert_eq!(
            follow_update_redirect(&rule, &tag, &visited, 302, Some(tag.as_str())),
            Err(RedirectDenied::Loop)
        );
    }

    /// The asset hosts belong to the updater alone: a favicon redirect to the CDN is another host,
    /// and an update purpose with no asset hosts keeps every hop on the feed host.
    #[test]
    fn only_the_update_purpose_may_leave_its_host_and_only_for_its_list() {
        let fav = favicon(&["https://a.test/i.png"]);
        assert!(!redirect_allowed(
            &fav,
            &url("https://a.test/i.png"),
            &url("https://release-assets.githubusercontent.com/i.png")
        ));
        let bare = Purpose::Update {
            feed_host: "github.com".to_owned(),
            asset_hosts: &[],
        };
        let from = url("https://github.com/a");
        assert!(!redirect_allowed(
            &bare,
            &from,
            &url("https://release-assets.githubusercontent.com/a")
        ));
        assert!(redirect_allowed(
            &github(),
            &from,
            &url("https://release-assets.githubusercontent.com/a")
        ));
        // An empty name in the list matches nothing.
        let empty = Purpose::Update {
            feed_host: "github.com".to_owned(),
            asset_hosts: &[""],
        };
        assert!(!redirect_allowed(
            &empty,
            &from,
            &url("https://evil.test/a")
        ));
        // The first address itself is never the CDN, and never has a query or fragment.
        for denied in [
            "https://release-assets.githubusercontent.com/a",
            "https://github.com/KJ-AIML/emblem/releases/latest/download/appcast.json?x=1",
            "https://github.com/KJ-AIML/emblem/releases/latest/download/appcast.json#x",
        ] {
            assert_eq!(
                allowed(&github(), &url(denied)),
                Err(ErrorCode::EgressDenied),
                "{denied}"
            );
        }
        for ok in [
            "https://github.com/KJ-AIML/emblem/releases/latest/download/appcast.json",
            "https://github.com/KJ-AIML/emblem/releases/latest/download/appcast.json.minisig",
            "https://github.com/KJ-AIML/emblem/releases/download/v0.1.0/Emblem-0.1.0.zip",
            "https://github.com/KJ-AIML/emblem/releases/download/v0.1.0/Emblem-0.1.0.zip.minisig",
        ] {
            assert_eq!(allowed(&github(), &url(ok)), Ok(()), "{ok}");
        }
    }
}
