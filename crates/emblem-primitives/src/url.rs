//! `SiteUrl`: a parsed URL whose scheme is on a short allow-list.

use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::borrow::Cow;
use std::fmt;

/// The schemes a page or a tab may have. Anything else (`javascript:`, `data:`, `blob:`,
/// `ftp:`, ...) is refused at the door, so the rest of the code never has to ask.
const ALLOWED_SCHEMES: [&str; 4] = ["http", "https", "about", "file"];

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
    /// It is a URL, but its scheme (lower case, as parsed) is not `http`, `https`, `about` or
    /// `file`.
    #[error("scheme `{0}` is not allowed")]
    SchemeNotAllowed(String),
}

impl SiteUrl {
    /// Parses `s`. Leading and trailing blanks are ignored and the scheme is matched without
    /// regard to case, as the URL standard says.
    pub fn parse(s: &str) -> Result<SiteUrl, UrlError> {
        let url = ::url::Url::parse(s).map_err(|e| UrlError::Invalid(e.to_string()))?;
        if !ALLOWED_SCHEMES.contains(&url.scheme()) {
            return Err(UrlError::SchemeNotAllowed(url.scheme().to_owned()));
        }
        Ok(SiteUrl(url))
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

    /// The host, lower case, if the URL has one (`about:blank` has none).
    pub fn host_str(&self) -> Option<&str> {
        self.0.host_str()
    }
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
            "description": "An http, https, about or file URL.",
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
