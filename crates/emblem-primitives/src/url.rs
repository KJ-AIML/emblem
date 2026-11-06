//! `SiteUrl`: a parsed URL whose scheme is on a short allow-list.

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
}
