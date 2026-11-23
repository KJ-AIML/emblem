//! `Site`: what a saved sign-in belongs to (P4 decision 7): the scheme (http or https), the
//! lowercase host without a leading `www.` or a trailing dot, and the port when it is not the
//! scheme's default. It travels and is stored as its text (`https://example.com`).
//!
//! P4 Task 0: the simplest constructors; Stream B makes them exact (IDNA, IP literals, `localhost`,
//! the registrable domain).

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
    /// The site of a page: `None` for anything but an http or https URL with a host.
    pub fn of_url(url: &SiteUrl) -> Option<Site> {
        let scheme = match url.scheme() {
            "http" => Scheme::Http,
            "https" => Scheme::Https,
            _ => return None,
        };
        let host = url.host_str()?.to_ascii_lowercase();
        let host = host.strip_suffix('.').unwrap_or(&host);
        let host = host.strip_prefix("www.").unwrap_or(host);
        if host.is_empty() {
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

    /// A site written as text (an import row, the Passwords page's edit box).
    pub fn parse(text: &str) -> Option<Site> {
        SiteUrl::parse(text.trim())
            .ok()
            .and_then(|u| Site::of_url(&u))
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

    /// Plain http: the save prompt says "Not secure".
    pub fn is_clear(&self) -> bool {
        self.scheme == Scheme::Http
    }

    /// The registrable domain (by the public suffix list). Task 0: none (Stream B).
    pub fn registrable(&self) -> Option<String> {
        None
    }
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
        Site::parse(&text).ok_or_else(|| serde::de::Error::custom("not an http or https site"))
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
}
