//! `Site`: what a saved sign-in belongs to (P4 decision 7): the scheme (http or https), the
//! lowercase host without a leading `www.` or a trailing dot, and the port when it is not the
//! scheme's default. It travels and is stored as its text (`https://example.com`).

use std::borrow::Cow;
use std::fmt;

use emblem_primitives::SiteUrl;
use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Scheme {
    Http,
    Https,
}

impl Scheme {
    fn as_str(self) -> &'static str {
        match self {
            Scheme::Http => "http",
            Scheme::Https => "https",
        }
    }

    fn default_port(self) -> u16 {
        match self {
            Scheme::Http => 80,
            Scheme::Https => 443,
        }
    }
}

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Site {
    scheme: Scheme,
    host: String,
    port: Option<u16>,
}

impl Site {
    /// The site of a page: `None` for anything but an http or https URL with a host. The host is
    /// the URL parser's (lower case ASCII, an internationalised name in punycode, an IPv6 address
    /// in brackets), without one trailing dot and a leading `www.`; the port only when it is not
    /// the scheme's own. Credentials, path, query and fragment are not part of a site.
    pub fn of_url(url: &SiteUrl) -> Option<Site> {
        let scheme = match url.scheme() {
            "http" => Scheme::Http,
            "https" => Scheme::Https,
            _ => return None,
        };
        let host = url.host_str()?.to_ascii_lowercase();
        let host = host.strip_suffix('.').unwrap_or(&host);
        let host = host.strip_prefix("www.").unwrap_or(host);
        if !is_host(host) {
            return None;
        }
        let port = url
            .port_or_known_default()
            .filter(|p| *p != scheme.default_port());
        Some(Site {
            scheme,
            host: host.to_owned(),
            port,
        })
    }

    /// A site written as text (an import row, the Passwords page's edit box), as Search's
    /// `Vault.host(of:)` reads one: blanks around it are ignored, text with no scheme is https,
    /// credentials are dropped, and any scheme but http and https (`android://`, `javascript:`,
    /// `ftp://`) is `None`.
    pub fn parse(text: &str) -> Option<Site> {
        let text = text.trim();
        if text.is_empty() {
            return None;
        }
        let url = if has_scheme(text) {
            SiteUrl::parse(text).ok()?
        } else {
            SiteUrl::parse(&format!("https://{text}")).ok()?
        };
        Site::of_url(&url)
    }

    /// `https://example.com`, `http://127.0.0.1:8123`.
    pub fn text(&self) -> String {
        match self.port {
            Some(port) => format!("{}://{}:{port}", self.scheme.as_str(), self.host),
            None => format!("{}://{}", self.scheme.as_str(), self.host),
        }
    }

    pub fn host(&self) -> &str {
        &self.host
    }

    pub fn port(&self) -> Option<u16> {
        self.port
    }

    pub fn scheme(&self) -> Scheme {
        self.scheme
    }

    /// Plain http: the save prompt says "Not secure".
    pub fn is_clear(&self) -> bool {
        self.scheme == Scheme::Http
    }

    /// The registrable domain by the bundled public suffix list (private suffixes included, so
    /// `alice.github.io` is its own): `example.com` for `accounts.example.com`, `bbc.co.uk` for
    /// `www.bbc.co.uk`. `None` for an IP address (v4 or v6), `localhost` (and a name under it),
    /// and a host that is itself a public suffix (`co.uk`, `github.io`): those have no siblings.
    pub fn registrable(&self) -> Option<String> {
        let host = self.host.as_str();
        if is_ip(host) || host == "localhost" || host.ends_with(".localhost") {
            return None;
        }
        if crate::site_identity::is_public_suffix(host) {
            return None;
        }
        psl::domain_str(host).map(str::to_owned)
    }
}

/// Does `text` start with a URL scheme and `://` (`https://`, `android://`)? Text without one
/// is a bare host (`example.com`, `example.com:8443/login`).
fn has_scheme(text: &str) -> bool {
    let Some((scheme, _)) = text.split_once("://") else {
        return false;
    };
    let mut chars = scheme.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
}

/// A host a site can have: DNS labels of ASCII letters, digits, `-` and `_` (an internationalised
/// name is in punycode by now), or an IPv6 literal. The URL parser lets through names no DNS has
/// (`=hyperlink("x`): they are no site.
fn is_host(host: &str) -> bool {
    if let Some(inner) = host.strip_prefix('[') {
        return inner.strip_suffix(']').is_some_and(|ip| {
            ip.bytes()
                .all(|b| b.is_ascii_hexdigit() || b == b':' || b == b'.')
        });
    }
    !host.is_empty()
        && host.split('.').all(|label| {
            !label.is_empty()
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        })
}

/// An IPv6 literal (`[::1]`), or a host whose last label is a number: the URL parser has turned
/// every IPv4 spelling into a dotted quad and refuses other names that end in a number.
fn is_ip(host: &str) -> bool {
    host.starts_with('[')
        || host
            .rsplit('.')
            .next()
            .is_some_and(|last| !last.is_empty() && last.bytes().all(|b| b.is_ascii_digit()))
}

/// The text, never more: a site is not secret, but keep the `Debug` short.
impl fmt::Debug for Site {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Site({})", self.text())
    }
}

impl Serialize for Site {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.text())
    }
}

impl<'de> Deserialize<'de> for Site {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        // Only the canonical text a `Site` writes (`text`): anything else stored is an error.
        Site::parse(&text)
            .filter(|site| site.text() == text)
            .ok_or_else(|| serde::de::Error::custom("not an http or https site"))
    }
}

impl JsonSchema for Site {
    fn schema_name() -> Cow<'static, str> {
        Cow::Borrowed("Site")
    }

    fn json_schema(_generator: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "type": "string",
            "description": "A site: http or https, its host and a port that is not the default (`https://example.com`).",
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn site_serde_is_its_text() {
        let site = Site::parse("https://www.Example.com./login").unwrap();
        assert_eq!(site.text(), "https://example.com");
        let json = serde_json::to_string(&site).unwrap();
        assert_eq!(json, r#""https://example.com""#);
        assert_eq!(serde_json::from_str::<Site>(&json).unwrap(), site);
        let local = Site::parse("http://127.0.0.1:8123/").unwrap();
        assert_eq!(local.text(), "http://127.0.0.1:8123");
        assert!(local.is_clear());
        assert_eq!(local.port(), Some(8123));
        assert_eq!(local.host(), "127.0.0.1");
        assert!(serde_json::from_str::<Site>(r#""about:blank""#).is_err());
    }
    fn site(text: &str) -> Option<String> {
        Site::parse(text).map(|s| s.text())
    }

    fn of(url: &str) -> Option<String> {
        Site::of_url(&SiteUrl::parse(url).unwrap()).map(|s| s.text())
    }

    #[test]
    fn of_url_takes_http_and_https_only() {
        assert_eq!(
            of("https://Accounts.Example.COM./x?y#z").as_deref(),
            Some("https://accounts.example.com")
        );
        assert_eq!(
            of("http://www.example.com:80/").as_deref(),
            Some("http://example.com")
        );
        assert_eq!(
            of("https://example.com:443/").as_deref(),
            Some("https://example.com")
        );
        assert_eq!(
            of("https://example.com:8443/").as_deref(),
            Some("https://example.com:8443")
        );
        assert_eq!(
            of("http://example.com:443/").as_deref(),
            Some("http://example.com:443")
        );
        assert_eq!(
            of("https://u:p@example.com/").as_deref(),
            Some("https://example.com")
        );
        assert_eq!(
            of("https://bücher.de/").as_deref(),
            Some("https://xn--bcher-kva.de")
        );
        assert_eq!(
            of("http://[::1]:8080/").as_deref(),
            Some("http://[::1]:8080")
        );
        assert_eq!(
            of("https://www.www.example.com/").as_deref(),
            Some("https://www.example.com")
        );
        for not in ["about:blank", "file:///tmp/x", "emblem://passwords"] {
            assert_eq!(of(not), None, "{not}");
        }
    }

    #[test]
    fn parse_reads_text_as_search_does() {
        assert_eq!(site("example.com").as_deref(), Some("https://example.com"));
        assert_eq!(
            site("  www.example.com/login  ").as_deref(),
            Some("https://example.com")
        );
        assert_eq!(
            site("example.com:8443/x").as_deref(),
            Some("https://example.com:8443")
        );
        assert_eq!(
            site("HTTP://Example.com").as_deref(),
            Some("http://example.com")
        );
        assert_eq!(
            site("https://user:pw@example.com/").as_deref(),
            Some("https://example.com")
        );
        assert_eq!(
            site("https://аpple.com/").as_deref(),
            Some("https://xn--pple-43d.com")
        );
        for not in [
            "",
            "   ",
            "android://abc@com.vendor.app/",
            "javascript:alert(1)",
            "ftp://example.com/",
            "data:text/html,hi",
            "file:///etc/passwd",
            "https://",
            "not a url",
            "=HYPERLINK(\"https://evil.example\")",
        ] {
            assert_eq!(site(not), None, "{not:?}");
        }
    }

    #[test]
    fn registrable_is_none_for_ip_localhost_and_suffixes() {
        let reg = |t: &str| Site::parse(t).unwrap().registrable();
        assert_eq!(
            reg("https://accounts.example.com").as_deref(),
            Some("example.com")
        );
        assert_eq!(reg("https://www.bbc.co.uk").as_deref(), Some("bbc.co.uk"));
        assert_eq!(
            reg("https://alice.github.io").as_deref(),
            Some("alice.github.io")
        );
        assert_eq!(
            reg("https://a.b.alice.github.io").as_deref(),
            Some("alice.github.io")
        );
        for none in [
            "http://127.0.0.1:8123",
            "http://10.0.0.1",
            "http://[::1]",
            "http://localhost:3000",
            "http://app.localhost",
            "https://co.uk",
            "https://github.io",
            "https://com",
            "http://intranet",
        ] {
            assert_eq!(reg(none), None, "{none}");
        }
    }

    #[test]
    fn a_stored_text_that_is_not_canonical_is_an_error_not_a_panic() {
        for bad in [
            r#""example.com""#,
            r#""https://example.com/""#,
            r#""https://Example.com""#,
            r#""javascript:alert(1)""#,
            r#""""#,
            r#"42"#,
        ] {
            assert!(serde_json::from_str::<Site>(bad).is_err(), "{bad}");
        }
        let site = Site::parse("http://[::1]:8080").unwrap();
        let back: Site = serde_json::from_str(&serde_json::to_string(&site).unwrap()).unwrap();
        assert_eq!(back, site);
    }
}
