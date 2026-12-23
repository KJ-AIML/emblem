//! `SiteUrl`: a parsed URL whose scheme is on a short allow-list.

use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::borrow::Cow;
use std::fmt;

/// The schemes a page or a tab may have. Anything else (`javascript:`, `data:`, `blob:`,
/// `ftp:`, ...) is refused at the door, so the rest of the code never has to ask.
const ALLOWED_SCHEMES: [&str; 5] = ["http", "https", "about", "file", INTERNAL_SCHEME];

/// The scheme of the internal pages, which the window draws itself (never a web view).
const INTERNAL_SCHEME: &str = "emblem";

/// The only hosts an `emblem:` URL may have: one per internal page.
const INTERNAL_HOSTS: [&str; 8] = [
    "history",
    "bookmarks",
    "downloads",
    "settings",
    "hidden",
    "passwords",
    "welcome",
    "reader",
];

/// The longest address a tab may be given, in bytes: 2 MiB, Chrome's limit. An address (`as_str`) is
/// ASCII, so a byte is a UTF-16 unit. The engine refuses a longer one at its door (`tab.navigate`,
/// `tab.new`, `field.submit`) and the web engine cancels a navigation to one before it copies any of it
/// (`emblem-web-wk`'s `MAX_COMMITTED_URL_UNITS`, the same number), so the tab's address and the page
/// it shows cannot disagree because of it.
pub const MAX_URL_BYTES: usize = 2 * 1024 * 1024;

/// A URL with an allowed scheme. It wraps `url::Url`.
///
/// `as_str` returns the URL exactly as parsed, credentials included, because navigation needs
/// them. Anything shown to a person or written to a log should use
/// `display_without_credentials`. There is no `Display` impl, so credentials cannot reach a
/// `format!("{url}")` by accident, and `Debug` hides them too.
///
/// On the wire it is the `as_str` string, so it round-trips exactly (credentials included: a
/// record that must not carry them has to scrub the URL first). Reading goes through `parse`, so
/// a stored or received string with a scheme off the allow-list is an error, not a `SiteUrl`.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct SiteUrl(::url::Url);

/// Why a string is not a `SiteUrl`.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum UrlError {
    /// The string is not a URL; the text is the parser's reason.
    #[error("not a valid URL: {0}")]
    Invalid(String),
    /// It is a URL, but its scheme (lower case, as parsed) is not `http`, `https`, `about`,
    /// `file` or `emblem`.
    #[error("scheme `{0}` is not allowed")]
    SchemeNotAllowed(String),
    /// An `emblem:` URL that is not `emblem://<page>` for one of the internal pages (`history`,
    /// `bookmarks`, `downloads`, `settings`, `hidden`, `passwords`, `welcome`, `reader`), or one with a user, a password or a port.
    /// The text is the URL without credentials.
    #[error("`{0}` is not an internal page")]
    InternalPageUnknown(String),
}

impl SiteUrl {
    /// Parses `s`. Leading and trailing blanks are ignored and the scheme is matched without
    /// regard to case, as the URL standard says.
    ///
    /// An `emblem:` URL must be `emblem://<page>` with one of the internal pages' hosts, matched
    /// without regard to case and kept in lower case, and no user, password or port
    /// (`UrlError::InternalPageUnknown`). What follows the host is the page's business
    /// (`emblem_domain::InternalPage::from_url`).
    pub fn parse(s: &str) -> Result<SiteUrl, UrlError> {
        let mut url = ::url::Url::parse(s).map_err(|e| UrlError::Invalid(e.to_string()))?;
        if !ALLOWED_SCHEMES.contains(&url.scheme()) {
            return Err(UrlError::SchemeNotAllowed(url.scheme().to_owned()));
        }
        if url.scheme() == INTERNAL_SCHEME {
            internal_host(&mut url)?;
        }
        Ok(SiteUrl(url))
    }

    /// Is this an internal page (`emblem://…`), which the window draws and no web view ever
    /// loads?
    pub fn is_internal(&self) -> bool {
        self.0.scheme() == INTERNAL_SCHEME
    }

    /// The normalised URL, credentials included.
    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }

    /// The URL with the username and password dropped: `http://u:p@h.com/x` shows as
    /// `http://h.com/x`.
    pub fn display_without_credentials(&self) -> String {
        let mut url = self.0.clone();
        // These only fail for a URL that cannot carry credentials (`about:blank`, `file:`),
        // and then there is nothing to remove.
        let _ = url.set_username("");
        let _ = url.set_password(None);
        url.into()
    }

    /// The URL's origin as an address: `scheme://host[:port]/`, the port only when the URL names
    /// one that is not the scheme's own, with no credentials, path, query or fragment
    /// (`https://u:p@a.com:8443/x?y#z` is `https://a.com:8443/`; `file:///tmp/x` is `file:///`). A
    /// URL that cannot be a base (`about:blank`, and what follows it) is `about:blank`.
    pub fn origin(&self) -> SiteUrl {
        let mut url = self.0.clone();
        if url.cannot_be_a_base() {
            return SiteUrl::parse("about:blank").unwrap_or_else(|_| self.clone());
        }
        // These only fail for a URL that cannot carry what is removed, and then it is not there.
        let _ = url.set_username("");
        let _ = url.set_password(None);
        url.set_path("/");
        url.set_query(None);
        url.set_fragment(None);
        SiteUrl(url)
    }

    /// This URL if its text is at most `max_bytes` long, else its origin (`origin`), and `None` when
    /// the origin is over `max_bytes` too: a host has no length limit of its own (`parse` takes a
    /// 20 MiB one), so a URL whose host is that long has an origin as long as itself, and there is
    /// nothing short to keep. What a list that a page can fill keeps, so that no entry is as long as
    /// the page made its address; the caller's "no address" is its answer to `None`.
    pub fn or_origin_over(&self, max_bytes: usize) -> Option<SiteUrl> {
        if self.0.as_str().len() <= max_bytes {
            return Some(self.clone());
        }
        let origin = self.origin();
        (origin.0.as_str().len() <= max_bytes).then_some(origin)
    }

    /// The host, lower case, if the URL has one (`about:blank` has none).
    pub fn host_str(&self) -> Option<&str> {
        self.0.host_str()
    }

    /// The scheme, lower case (`https`, `about`, `emblem`).
    pub fn scheme(&self) -> &str {
        self.0.scheme()
    }

    /// The port: the one written in the URL, else the scheme's default (443 for `https`, 80 for
    /// `http`); `None` for a scheme that has no default and a URL that names none.
    pub fn port_or_known_default(&self) -> Option<u16> {
        self.0.port_or_known_default()
    }

    /// Does the URL carry a user name or a password?
    pub fn has_credentials(&self) -> bool {
        !self.0.username().is_empty() || self.0.password().is_some()
    }

    /// How many bytes of data the address carries after its path: the query (after `?`) and the
    /// fragment (after `#`), as parsed and percent-encoded, without the two marks. ADR-010 decision
    /// 5's exfiltration rule counts these (`https://a.com/x?q=12#ab` carries 6).
    pub fn data_bytes(&self) -> usize {
        let query = self.0.query().map_or(0, str::len);
        let fragment = self.0.fragment().map_or(0, str::len);
        query.saturating_add(fragment)
    }

    /// How many bytes the path has, as parsed and percent-encoded, with its leading `/`
    /// (`https://a.com/x/y?q` has 4; `https://a.com` has 1, its `/`). ADR-011 counts the bytes
    /// beyond the first 64.
    pub fn path_bytes(&self) -> usize {
        self.0.path().len()
    }

    /// Is the host an IPv4 or IPv6 address (`127.0.0.1`, `[::1]`), not a name? Such a host has no
    /// labels to count (ADR-011).
    pub fn host_is_ip(&self) -> bool {
        matches!(
            self.0.host(),
            Some(::url::Host::Ipv4(_) | ::url::Host::Ipv6(_))
        )
    }

    /// `reference` read against this URL, as a link on this page would be (`/favicon.ico` on
    /// `https://a.com/x/y` is `https://a.com/favicon.ico`); `None` when the result is not a
    /// `SiteUrl` (not a URL, or a scheme off the allow-list).
    pub fn join(&self, reference: &str) -> Option<SiteUrl> {
        let joined = self.0.join(reference).ok()?;
        SiteUrl::parse(joined.as_str()).ok()
    }
}

/// The longest host a `WebOrigin` keeps, in bytes: a DNS name is at most 253 characters, so a
/// longer host names nothing a network can reach (the URL standard puts no length on a host, and
/// `SiteUrl::parse` takes a 20 MiB one).
pub const MAX_ORIGIN_HOST_BYTES: usize = 253;

/// A web page's origin as a person reads it: scheme, host and port of an `http` or `https` URL
/// (`https://mail.example.com`, `http://localhost:3000`). `https://a.com` and `https://a.com:443`
/// are the same origin; `http://a.com` and `https://a.com` are two, and so are two ports of a
/// host. It has no user, password, path, query or fragment, so it is safe to show and to log.
///
/// Only `SiteUrl::web_origin` makes one: `about:`, `file:` and `emblem:` URLs have none.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct WebOrigin {
    secure: bool,
    host: String,
    port: u16,
}

impl WebOrigin {
    /// `https` or `http`.
    pub fn scheme(&self) -> &'static str {
        if self.secure { "https" } else { "http" }
    }

    /// The host, lower case as parsed (`[::1]` for an IPv6 address).
    pub fn host(&self) -> &str {
        &self.host
    }

    /// The port: the one written, else the scheme's own (443 or 80).
    pub fn port(&self) -> u16 {
        self.port
    }
}

/// `https://a.com`, `http://localhost:3000`: the port only when it is not the scheme's own.
impl fmt::Display for WebOrigin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let default = if self.secure { 443 } else { 80 };
        if self.port == default {
            write!(f, "{}://{}", self.scheme(), self.host)
        } else {
            write!(f, "{}://{}:{}", self.scheme(), self.host, self.port)
        }
    }
}

impl SiteUrl {
    /// The URL's `WebOrigin`, for an `http` or `https` URL with a host of at most
    /// `MAX_ORIGIN_HOST_BYTES`; `None` for every other URL (`about:blank`, `file:`, `emblem://`).
    pub fn web_origin(&self) -> Option<WebOrigin> {
        let secure = match self.0.scheme() {
            "https" => true,
            "http" => false,
            _ => return None,
        };
        let host = self.0.host_str()?;
        if host.is_empty() || host.len() > MAX_ORIGIN_HOST_BYTES {
            return None;
        }
        Some(WebOrigin {
            secure,
            host: host.to_owned(),
            port: self.0.port_or_known_default()?,
        })
    }
}

/// Checks the host of an `emblem:` URL (see `SiteUrl::parse`) and puts it in lower case. The
/// URL parser keeps the case of a host for a scheme it does not know.
fn internal_host(url: &mut ::url::Url) -> Result<(), UrlError> {
    let refuse = |url: &::url::Url| {
        let mut shown = url.clone();
        let _ = shown.set_username("");
        let _ = shown.set_password(None);
        UrlError::InternalPageUnknown(shown.into())
    };
    let Some(host) = url.host_str().map(str::to_ascii_lowercase) else {
        return Err(refuse(url));
    };
    let plain = url.username().is_empty() && url.password().is_none() && url.port().is_none();
    if !plain || !INTERNAL_HOSTS.contains(&host.as_str()) {
        return Err(refuse(url));
    }
    if url.host_str() != Some(host.as_str()) {
        url.set_host(Some(&host)).map_err(|_| refuse(url))?;
    }
    Ok(())
}

impl fmt::Debug for SiteUrl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("SiteUrl")
            .field(&self.display_without_credentials())
            .finish()
    }
}

impl Serialize for SiteUrl {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for SiteUrl {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        SiteUrl::parse(&text).map_err(D::Error::custom)
    }
}

impl JsonSchema for SiteUrl {
    fn schema_name() -> Cow<'static, str> {
        Cow::Borrowed("SiteUrl")
    }

    fn json_schema(_generator: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "type": "string",
            "format": "uri",
            "description": "An http, https, about, file or emblem (internal page) URL.",
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_origin_is_the_site_without_credentials_path_query_or_fragment() {
        let origin = |s: &str| SiteUrl::parse(s).unwrap().origin().as_str().to_owned();
        assert_eq!(
            origin("https://u:p@a.com:8443/x?y#z"),
            "https://a.com:8443/"
        );
        assert_eq!(origin("http://A.com/x/y"), "http://a.com/");
        // The scheme's own port is not written, as the URL standard says.
        assert_eq!(origin("https://a.com:443/x"), "https://a.com/");
        assert_eq!(origin("file:///tmp/x#y"), "file:///");
        assert_eq!(origin("emblem://history?q=1"), "emblem://history/");
        assert_eq!(origin("about:blank#frag"), "about:blank");
        // A long `about:` URL, which has no host to keep, is blank.
        assert_eq!(
            origin(&format!("about:{}", "a".repeat(50_000))),
            "about:blank"
        );
        // What it gives is a URL of the same kind: it parses back to itself.
        let again = SiteUrl::parse("https://u:p@a.com:8443/x").unwrap().origin();
        assert_eq!(SiteUrl::parse(again.as_str()).unwrap(), again);
    }

    /// MCP Phase 3d-i: an origin is scheme, host and port of an http(s) URL; nothing else has one.
    #[test]
    fn the_data_an_address_carries_is_its_query_and_fragment() {
        let bytes = |s: &str| SiteUrl::parse(s).unwrap().data_bytes();
        assert_eq!(bytes("https://a.com/x"), 0);
        assert_eq!(bytes("https://a.com/x?"), 0);
        assert_eq!(bytes("https://a.com/x?q=12#ab"), 6);
        assert_eq!(bytes("https://a.com/#abc"), 3);
        // Percent-encoded as parsed: a space is three bytes.
        assert_eq!(bytes("https://a.com/?a b"), 5);
        assert_eq!(bytes("about:blank"), 0);
    }

    /// ADR-011: the path's bytes (with its `/`, percent-encoded as parsed), and whether the host is
    /// an address rather than a name.
    #[test]
    fn the_path_is_measured_and_an_ip_host_is_known() {
        let url = |s: &str| SiteUrl::parse(s).unwrap();
        assert_eq!(url("https://a.com").path_bytes(), 1);
        assert_eq!(url("https://a.com/x/y?q=1#f").path_bytes(), 4);
        assert_eq!(url("https://a.com/a b").path_bytes(), 6);
        assert_eq!(url("about:blank").path_bytes(), 5);
        for (s, ip) in [
            ("http://127.0.0.1:5000/", true),
            ("http://0x7f.1/", true),
            ("http://[::1]/", true),
            ("http://localhost/", false),
            ("https://www.a.com/", false),
            ("about:blank", false),
        ] {
            assert_eq!(url(s).host_is_ip(), ip, "{s}");
        }
    }

    #[test]
    fn a_web_origin_is_scheme_host_and_port() {
        let origin = |s: &str| {
            SiteUrl::parse(s)
                .unwrap()
                .web_origin()
                .map(|o| o.to_string())
        };
        assert_eq!(
            origin("https://u:p@Mail.Example.com/inbox?x#y").as_deref(),
            Some("https://mail.example.com")
        );
        assert_eq!(
            origin("http://localhost:3000/app").as_deref(),
            Some("http://localhost:3000")
        );
        assert_eq!(
            origin("https://a.com:443/").as_deref(),
            Some("https://a.com")
        );
        assert_eq!(origin("http://a.com:80/").as_deref(), Some("http://a.com"));
        assert_eq!(
            origin("http://[::1]:8080/").as_deref(),
            Some("http://[::1]:8080")
        );
        assert_eq!(
            origin("http://127.0.0.1/").as_deref(),
            Some("http://127.0.0.1")
        );
        for none in ["about:blank", "file:///tmp/x", "emblem://settings"] {
            assert_eq!(origin(none), None, "{none}");
        }
        let o = |s: &str| SiteUrl::parse(s).unwrap().web_origin().unwrap();
        assert_eq!(o("https://a.com/x"), o("https://a.com:443/y"));
        assert_ne!(o("https://a.com/"), o("http://a.com/"));
        assert_ne!(o("https://a.com/"), o("https://a.com:8443/"));
        assert_ne!(o("https://a.com/"), o("https://b.a.com/"));
        let w = o("http://localhost:3000/");
        assert_eq!(
            (w.scheme(), w.host(), w.port()),
            ("http", "localhost", 3000)
        );
        // A host no DNS name can be has no origin.
        let long = format!("https://{}.com/", "a".repeat(MAX_ORIGIN_HOST_BYTES));
        assert_eq!(origin(&long), None);
    }

    /// Whole-branch review WA-3, the probe: the URL standard puts no length on a host, and neither
    /// does `SiteUrl::parse`, so a URL with a 20 MiB host parses and its origin is as long as it.
    #[test]
    fn a_20_mib_host_is_a_url_and_its_origin_is_as_long_as_it() {
        let long = format!("https://{}.test/path?q=1", "a".repeat(20 << 20));
        let url = SiteUrl::parse(&long).unwrap();
        assert!(url.origin().as_str().len() > 20 << 20);
    }

    #[test]
    fn a_url_whose_origin_is_over_the_limit_too_has_nothing_to_keep() {
        let host = |n: usize| format!("https://{}.test/", "a".repeat(n));
        let max = 2_048;
        // The origin fits: it is kept in place of the long path.
        let long_path = SiteUrl::parse(&format!("https://a.test/{}", "x".repeat(10_000))).unwrap();
        assert_eq!(
            long_path.or_origin_over(max).as_ref().map(SiteUrl::as_str),
            Some("https://a.test/")
        );
        // A host that makes the origin as long as the URL leaves nothing to keep.
        let big = SiteUrl::parse(&host(20 << 20)).unwrap();
        assert_eq!(big.or_origin_over(max), None);
        // One that is just over the limit (origin and URL are the same text), and one just under.
        let over = SiteUrl::parse(&host(max)).unwrap();
        assert_eq!(over.or_origin_over(max), None);
        let under = SiteUrl::parse(&host(max - 20)).unwrap();
        assert_eq!(under.or_origin_over(max).as_ref(), Some(&under));
    }

    #[test]
    fn a_url_over_the_limit_is_its_origin_and_one_at_it_is_itself() {
        let head = "https://a.com/";
        let at = format!("{head}{}", "x".repeat(2_048 - head.len()));
        let over = format!("{at}x");
        let at = SiteUrl::parse(&at).unwrap();
        let over = SiteUrl::parse(&over).unwrap();
        assert_eq!(at.or_origin_over(2_048).as_ref(), Some(&at));
        assert_eq!(
            over.or_origin_over(2_048).as_ref().map(SiteUrl::as_str),
            Some("https://a.com/")
        );
        assert_eq!(over.or_origin_over(usize::MAX).as_ref(), Some(&over));
    }

    #[test]
    fn url_hides_credentials() {
        let u = SiteUrl::parse("http://u:p@h.com/x").unwrap();
        assert_eq!(u.display_without_credentials(), "http://h.com/x");
    }

    #[test]
    fn url_hides_a_username_without_a_password() {
        let u = SiteUrl::parse("https://u@h.com/x").unwrap();
        assert_eq!(u.display_without_credentials(), "https://h.com/x");
    }

    #[test]
    fn url_without_credentials_is_unchanged() {
        let u = SiteUrl::parse("https://h.com/x?q=1#top").unwrap();
        assert_eq!(u.display_without_credentials(), "https://h.com/x?q=1#top");
        assert_eq!(u.as_str(), "https://h.com/x?q=1#top");
    }

    #[test]
    fn url_keeps_credentials_in_as_str_but_not_in_debug() {
        let u = SiteUrl::parse("http://u:secret@h.com/x").unwrap();
        assert_eq!(u.as_str(), "http://u:secret@h.com/x");
        assert!(!format!("{u:?}").contains("secret"));
    }

    #[test]
    fn url_rejects_javascript_scheme() {
        assert_eq!(
            SiteUrl::parse("javascript:alert(1)"),
            Err(UrlError::SchemeNotAllowed("javascript".into()))
        );
        // Case and leading blanks do not get around the check.
        assert!(matches!(
            SiteUrl::parse("  JaVaScRiPt:alert(1)"),
            Err(UrlError::SchemeNotAllowed(_))
        ));
    }

    #[test]
    fn scheme_port_credentials_and_join() {
        let u = SiteUrl::parse("HTTPS://u:p@Example.com/a/b").unwrap();
        assert_eq!(u.scheme(), "https");
        assert_eq!(u.port_or_known_default(), Some(443));
        assert!(u.has_credentials());
        let plain = SiteUrl::parse("http://example.com:8080/").unwrap();
        assert_eq!(plain.port_or_known_default(), Some(8080));
        assert!(!plain.has_credentials());
        assert_eq!(
            plain.join("/favicon.ico").map(|j| j.as_str().to_owned()),
            Some("http://example.com:8080/favicon.ico".to_owned())
        );
        assert_eq!(plain.join("javascript:alert(1)"), None);
        let blank = SiteUrl::parse("about:blank").unwrap();
        assert_eq!(blank.port_or_known_default(), None);
    }

    #[test]
    fn url_rejects_other_schemes() {
        for s in [
            "data:text/html,hi",
            "ftp://h.com/",
            "blob:https://h.com/x",
            "ws://h.com/",
            "view-source:https://h.com/",
        ] {
            assert!(
                matches!(SiteUrl::parse(s), Err(UrlError::SchemeNotAllowed(_))),
                "{s}"
            );
        }
    }

    #[test]
    fn url_accepts_http_https_about_file() {
        for s in [
            "http://h.com/",
            "https://h.com/",
            "about:blank",
            "file:///Users/x/a.html",
        ] {
            assert!(SiteUrl::parse(s).is_ok(), "{s}");
        }
    }

    #[test]
    fn emblem_urls_parse_only_known_hosts() {
        for s in [
            "emblem://history",
            "emblem://bookmarks",
            "emblem://downloads",
            "emblem://settings",
            "emblem://hidden",
            "emblem://passwords",
            "emblem://welcome",
            "emblem://reader?tab=3",
            "emblem://history/",
        ] {
            let u = SiteUrl::parse(s).unwrap();
            assert!(u.is_internal(), "{s}");
        }
        // The scheme and the host are matched without regard to case, and kept in lower case.
        let u = SiteUrl::parse("  EMBLEM://History ").unwrap();
        assert_eq!(u.as_str(), "emblem://history");
        assert_eq!(u.host_str(), Some("history"));
        for s in [
            "emblem://",
            "emblem:history",
            "emblem:///history",
            "emblem://evil",
            "emblem://historyx",
            "emblem://history.evil.example",
            "emblem://u:p@history",
            "emblem://u@settings",
            "emblem://history:80",
            "emblem://newtab",
        ] {
            assert!(
                matches!(SiteUrl::parse(s), Err(UrlError::InternalPageUnknown(_))),
                "{s}: {:?}",
                SiteUrl::parse(s)
            );
        }
        // A web page is not internal, even one whose host is a page's name.
        for s in [
            "https://history/",
            "http://settings.example/",
            "about:blank",
        ] {
            assert!(!SiteUrl::parse(s).unwrap().is_internal(), "{s}");
        }
        // Through serde too.
        let back: SiteUrl = serde_json::from_str(r#""emblem://settings""#).unwrap();
        assert!(back.is_internal());
        assert!(serde_json::from_str::<SiteUrl>(r#""emblem://evil""#).is_err());
    }

    #[test]
    fn url_rejects_garbage() {
        assert!(matches!(SiteUrl::parse(""), Err(UrlError::Invalid(_))));
        assert!(matches!(
            SiteUrl::parse("not a url"),
            Err(UrlError::Invalid(_))
        ));
        assert!(matches!(
            SiteUrl::parse("http://"),
            Err(UrlError::Invalid(_))
        ));
    }

    #[test]
    fn url_host_str() {
        assert_eq!(
            SiteUrl::parse("https://Example.com:8080/x")
                .unwrap()
                .host_str(),
            Some("example.com")
        );
        assert_eq!(SiteUrl::parse("about:blank").unwrap().host_str(), None);
    }

    #[test]
    fn url_serializes_as_its_string() {
        let u = SiteUrl::parse("https://h.com/x?q=1#top").unwrap();
        assert_eq!(
            serde_json::to_string(&u).unwrap(),
            r#""https://h.com/x?q=1#top""#
        );
        // The string is the normalised URL, so a round trip is exact.
        let back: SiteUrl = serde_json::from_str(r#""HTTPS://H.com""#).unwrap();
        assert_eq!(back.as_str(), "https://h.com/");
        assert_eq!(
            serde_json::from_str::<SiteUrl>(&serde_json::to_string(&back).unwrap()).unwrap(),
            back
        );
    }

    #[test]
    fn url_serde_keeps_credentials_so_navigation_still_works() {
        let u = SiteUrl::parse("http://u:p@h.com/x").unwrap();
        assert_eq!(
            serde_json::to_string(&u).unwrap(),
            r#""http://u:p@h.com/x""#
        );
    }

    #[test]
    fn url_deserialize_goes_through_parse() {
        for text in [
            r#""javascript:alert(1)""#,
            r#""data:text/html,hi""#,
            r#""ftp://h.com/""#,
            r#""blob:https://h.com/x""#,
            r#""not a url""#,
            r#""""#,
            "42",
            "null",
            r#"{"url":"https://h.com/"}"#,
        ] {
            assert!(serde_json::from_str::<SiteUrl>(text).is_err(), "{text}");
        }
        let err = serde_json::from_str::<SiteUrl>(r#""javascript:alert(1)""#).unwrap_err();
        assert!(err.to_string().contains("javascript"), "{err}");
    }

    #[test]
    fn url_schema_is_a_string() {
        let schema = schemars::schema_for!(SiteUrl);
        assert_eq!(schema.get("type").and_then(|t| t.as_str()), Some("string"));
    }

    #[test]
    fn parsing_what_parsing_wrote_changes_nothing() {
        // The bookmarks reader parses a stored address again and keeps the result: that is only
        // safe if a second parse is a fixed point (a stored address is never "mended" twice, and a
        // mended document needs no mending on the next launch).
        for text in [
            "https://b\u{fc}cher.example/",
            "https://\u{4f8b}\u{3048}.jp/\u{30d1}\u{30b9}?q=\u{3042}#\u{30d5}",
            "https://xn--bcher-kva.example/",
            "https://a.example:8443/x",
            "https://a.example:443/",
            "http://a.example:80/",
            "http://[::1]:8080/p",
            "https://u:p@a.example/",
            "https://user@a.example:8443/x?y#z",
            "https://a.example/p#frag",
            "https://a.example/p?q=1#",
            "HTTPS://EXAMPLE.COM/Path",
            "https://Example.COM",
            "https://a.example/a%20b?q=%7Bx%7D",
            "https://a.example/a b?q={x}",
            "https://a.example/%zz%41",
            "https://example.com./",
            "https://example.com.:8443/a",
            "  https://a.example/with-blanks  ",
            "https://a.example/../a/./b/../c",
            "https://a.example//double//slash",
            "about:blank",
            "file:///tmp/a%20b",
            "emblem://History",
            "emblem://reader?tab=7",
        ] {
            let once = SiteUrl::parse(text).unwrap();
            let twice = SiteUrl::parse(once.as_str()).unwrap();
            assert_eq!(twice, once, "{text}");
            assert_eq!(twice.as_str(), once.as_str(), "{text}");
        }
    }
}
