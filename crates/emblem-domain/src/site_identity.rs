//! Site identity: what the tab row shows of a page's site, so a person can tell `github.com`
//! from `github.com.login.evil.example` at a glance.
//!
//! The registrable domain is the public suffix plus one label, from the compiled-in public suffix
//! list (the `psl` crate, private suffixes included, so `alice.github.io` and `bob.github.io` are
//! two sites). The host comes from the URL parser, so it is lower case ASCII and an
//! internationalised name is in punycode: it is shown as it is, never prettified, and
//! `punycode` says it is there so the tab row can warn about a look-alike.
//!
//! No registrable domain: an IP address (IPv4 or `[IPv6]`), a single-label name (`localhost`,
//! `myserver`) and a bare public suffix are their own identity (the whole host, no subdomain).
//! `about:` and `file:` pages have an empty identity.

use emblem_primitives::SiteUrl;

/// The parts of a page's site the tab row shows.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Identity {
    /// The registrable domain (`github.com`, `bbc.co.uk`); the whole host when it has none
    /// (an IP address, `localhost`); empty for `about:` and `file:` pages.
    pub registrable: String,
    /// The labels before the registrable domain (`docs`, `a.b`), empty when there are none.
    pub subdomain: String,
    /// The scheme is `https`.
    pub secure: bool,
    /// Some label of the host starts with `xn--`: the name is (partly) internationalised.
    pub punycode: bool,
}

/// The identity of the site `url` is on.
pub fn of(url: &SiteUrl) -> Identity {
    let secure = url.as_str().starts_with("https:");
    let Some(host) = url.host_str().filter(|_| web_scheme(url)) else {
        return Identity::default();
    };
    let host = host.strip_suffix('.').unwrap_or(host);
    let punycode = host.split('.').any(|label| label.starts_with("xn--"));
    let registrable = if is_ip(host) {
        host
    } else {
        psl::domain_str(host).unwrap_or(host)
    };
    let subdomain = host
        .strip_suffix(registrable)
        .map_or("", |rest| rest.trim_end_matches('.'));
    Identity {
        registrable: registrable.to_owned(),
        subdomain: subdomain.to_owned(),
        secure,
        punycode,
    }
}

/// Is `host` itself a public suffix of the list (`com`, `co.uk`, `github.io`): a name many sites
/// end in, which is no page's site (`of` gives a page there the whole host, and a page on `a.com`
/// is on `a.com`)? Not an IP address, and not a name the list does not know (`localhost`, an
/// intranet name), which is a site of its own. Case and one trailing dot are ignored.
pub fn is_public_suffix(host: &str) -> bool {
    let host = host.strip_suffix('.').unwrap_or(host).to_ascii_lowercase();
    !host.is_empty()
        && !is_ip(&host)
        && psl::suffix(host.as_bytes())
            .is_some_and(|s| s.is_known() && s.as_bytes() == host.as_bytes())
}

fn web_scheme(url: &SiteUrl) -> bool {
    let text = url.as_str();
    text.starts_with("http:") || text.starts_with("https:")
}

/// An IPv6 literal, or a host whose last label is a number: the URL parser has turned every
/// IPv4 spelling into a dotted quad, and refuses other names that end in a number.
fn is_ip(host: &str) -> bool {
    host.starts_with('[')
        || host
            .rsplit('.')
            .next()
            .is_some_and(|last| !last.is_empty() && last.bytes().all(|b| b.is_ascii_digit()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(s: &str) -> Identity {
        of(&SiteUrl::parse(s).expect("a URL"))
    }

    fn ident(registrable: &str, subdomain: &str, secure: bool, punycode: bool) -> Identity {
        Identity {
            registrable: registrable.to_owned(),
            subdomain: subdomain.to_owned(),
            secure,
            punycode,
        }
    }

    #[test]
    fn a_bare_public_suffix_is_told_from_a_site() {
        for suffix in ["com", "co.uk", "github.io", "com.", "COM", "GitHub.IO"] {
            assert!(is_public_suffix(suffix), "{suffix}");
        }
        for site in [
            "a.com",
            "bbc.co.uk",
            "alice.github.io",
            "localhost",
            "intranet",
            "192.168.0.1",
            "[::1]",
            "",
        ] {
            assert!(!is_public_suffix(site), "{site}");
        }
    }

    #[test]
    fn identity_splits_subdomain() {
        assert_eq!(
            id("https://docs.github.com/en"),
            ident("github.com", "docs", true, false)
        );
        assert_eq!(
            id("https://github.com/"),
            ident("github.com", "", true, false)
        );
        assert_eq!(
            id("https://a.b.c.example.org/"),
            ident("example.org", "a.b.c", true, false)
        );
        // `www` is a subdomain like another; the view decides whether to show it.
        assert_eq!(
            id("https://www.example.com/"),
            ident("example.com", "www", true, false)
        );
    }

    #[test]
    fn identity_flags_http_and_punycode() {
        assert!(!id("http://example.com/").secure);
        assert!(id("https://example.com/").secure);
        assert!(!id("https://example.com/").punycode);
        // The URL parser punycodes an internationalised host.
        let idn = id("https://bücher.de/");
        assert!(idn.punycode);
        assert_eq!(idn.registrable, "xn--bcher-kva.de");
        assert!(idn.secure);
        let sub = id("http://shop.xn--bcher-kva.de/");
        assert_eq!((sub.punycode, sub.secure), (true, false));
        assert_eq!(
            (sub.registrable.as_str(), sub.subdomain.as_str()),
            ("xn--bcher-kva.de", "shop")
        );
        // A look-alike for a known site: the flag is what the tab row warns about.
        assert!(id("https://\u{430}\u{440}\u{440}\u{4cf}\u{435}.com/").punycode);
    }

    #[test]
    fn punycode_means_a_label_that_starts_with_xn_dash_dash() {
        assert!(id("https://xn--80ak6aa92e.com/").punycode);
        assert!(id("https://shop.xn--bcher-kva.de/").punycode);
        assert!(id("https://XN--BCHER-KVA.de/").punycode);
        assert!(!id("https://my-xn--thing.com/").punycode);
        assert!(!id("https://axn--b.com/").punycode);
        assert!(!id("https://example.com/xn--path").punycode);
        assert!(!id("https://example.com/?q=xn--x").punycode);
    }

    #[test]
    fn multi_part_suffixes_are_respected() {
        assert_eq!(
            id("https://www.bbc.co.uk/news"),
            ident("bbc.co.uk", "www", true, false)
        );
        assert_eq!(
            id("https://bbc.co.uk/"),
            ident("bbc.co.uk", "", true, false)
        );
        assert_eq!(
            id("https://a.b.example.com.au/"),
            ident("example.com.au", "a.b", true, false)
        );
    }

    #[test]
    fn private_suffixes_split_sites_that_share_a_host() {
        // Two people's pages on github.io are two sites.
        assert_eq!(
            id("https://alice.github.io/p"),
            ident("alice.github.io", "", true, false)
        );
        assert_eq!(
            id("https://docs.alice.github.io/"),
            ident("alice.github.io", "docs", true, false)
        );
        assert_eq!(
            id("https://my.vercel.app/"),
            ident("my.vercel.app", "", true, false)
        );
    }

    #[test]
    fn ports_credentials_paths_and_a_trailing_dot_do_not_matter() {
        assert_eq!(
            id("https://u:pw@docs.github.com:8443/a?b#c"),
            ident("github.com", "docs", true, false)
        );
        assert_eq!(
            id("https://docs.github.com./"),
            ident("github.com", "docs", true, false)
        );
        assert_eq!(
            id("https://DOCS.GitHub.COM/"),
            ident("github.com", "docs", true, false)
        );
    }

    #[test]
    fn an_ip_address_is_its_own_identity() {
        assert_eq!(
            id("http://192.168.1.1/admin"),
            ident("192.168.1.1", "", false, false)
        );
        assert_eq!(
            id("https://10.0.0.5:8443/"),
            ident("10.0.0.5", "", true, false)
        );
        assert_eq!(id("http://[::1]:3000/"), ident("[::1]", "", false, false));
        assert_eq!(
            id("http://[2001:db8::1]/"),
            ident("[2001:db8::1]", "", false, false)
        );
        // An address the URL parser normalises (hex and short forms) is a plain dotted quad.
        assert_eq!(id("http://0x7f.1/"), ident("127.0.0.1", "", false, false));
    }

    #[test]
    fn localhost_and_bare_names_are_their_own_identity() {
        assert_eq!(
            id("http://localhost:3000/"),
            ident("localhost", "", false, false)
        );
        assert_eq!(id("http://myserver/"), ident("myserver", "", false, false));
        // A name under .localhost is a site of its own, like one under any other suffix.
        assert_eq!(
            id("http://app.localhost/"),
            ident("app.localhost", "", false, false)
        );
        assert_eq!(
            id("http://api.app.localhost/"),
            ident("app.localhost", "api", false, false)
        );
        assert_eq!(
            id("http://nas.local/"),
            ident("nas.local", "", false, false)
        );
        // A public suffix on its own has no registrable domain either.
        assert_eq!(id("https://co.uk/"), ident("co.uk", "", true, false));
        assert_eq!(
            id("https://github.io/"),
            ident("github.io", "", true, false)
        );
    }

    #[test]
    fn about_and_file_have_no_registrable_domain() {
        assert_eq!(id("about:blank"), ident("", "", false, false));
        assert_eq!(id("about:newtab"), ident("", "", false, false));
        assert_eq!(id("file:///Users/me/a.html"), ident("", "", false, false));
        assert_eq!(
            id("file://server/share/a.html"),
            ident("", "", false, false)
        );
    }
}
