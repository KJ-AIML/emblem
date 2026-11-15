//! Pages that open tabs, and links for other apps (inv #9).
//!
//! - **The pop-up ledger.** A page may open a tab (`target=_blank`, `window.open`) only within
//!   `GESTURE_WINDOW_MS` of a click or a key the person pressed on it, or when its site is on the
//!   allow list (`Settings::popup_sites`, by registrable domain: `site_of`). Anything else is
//!   blocked: its view is destroyed and it is listed on the opener's tab (`Tab::blocked`, at most
//!   `BLOCKED_CAP`, runtime only, cleared when the tab navigates), with **Open** and **Always
//!   allow**.
//! - **Other apps.** A link whose scheme no web view handles (`mailto:`, `tel:`, `zoommtg:`, ...)
//!   is an `ExternalUrl`. `mailto:` and `tel:` go to macOS after a gesture
//!   (`ExternalUrl::opens_without_asking`); any other scheme is dropped for now (it will ask
//!   first, Task 4); without a gesture nothing opens.

use std::borrow::Cow;
use std::fmt;

use emblem_primitives::{PopupId, SiteUrl};
use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::site_identity;

/// How many blocked pop-ups a tab lists; past it the oldest goes. A page that opens pop-ups in a
/// loop keeps at most this many entries (Review Focus 1).
pub const BLOCKED_CAP: usize = 20;

/// How long after a click or a key on a page it may open a tab, in milliseconds.
pub const GESTURE_WINDOW_MS: u64 = 1_000;

/// The longest `ExternalUrl`, in bytes.
pub const MAX_EXTERNAL_URL: usize = 4_096;

/// The longest scheme of an `ExternalUrl`.
const MAX_SCHEME: usize = 32;

/// Schemes a web view loads itself (or that are ours): never handed to another app.
const WEB_SCHEMES: [&str; 10] = [
    "http",
    "https",
    "about",
    "file",
    "data",
    "blob",
    "javascript",
    "ws",
    "wss",
    "emblem",
];

/// The schemes that open in another app after a gesture, without asking.
const OPEN_WITHOUT_ASKING: [&str; 2] = ["mailto", "tel"];

/// A pop-up that was blocked: its id on the list (`popup.open` names it, so an entry that
/// another one pushed out of the list is never opened by mistake) and the page it would have
/// loaded (`None`: a blank one).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlockedPopup {
    pub id: PopupId,
    pub url: Option<SiteUrl>,
}

/// The longest address a blocked pop-up keeps whole, in bytes (the page names it, and 20 entries per
/// tab are held in memory), like the history's. A longer one is kept as its origin, and none at all
/// when that is over the limit too. (A closed tab keeps what a session keeps, `session::MAX_SESSION_URL_BYTES`.)
pub const MAX_KEPT_URL_BYTES: usize = 2_048;

/// Adds `popup` to a tab's blocked list, dropping the oldest past `BLOCKED_CAP`. Its address is
/// kept whole up to `MAX_KEPT_URL_BYTES` and as its origin past that: the page names it, and 20
/// entries of a tab (each as long as the page likes) are held in memory.
pub fn push_blocked(list: &mut Vec<BlockedPopup>, mut popup: BlockedPopup) {
    // An address whose origin is over the limit too (a 20 MiB host) leaves no address at all.
    popup.url = popup
        .url
        .and_then(|url| url.or_origin_over(MAX_KEPT_URL_BYTES));
    list.push(popup);
    if list.len() > BLOCKED_CAP {
        let extra = list.len() - BLOCKED_CAP;
        list.drain(..extra);
    }
}

/// The key of `url`'s site on the allow list (`Settings::popup_sites`): its registrable domain
/// (`site_identity`), `None` for a page without one (`about:`, `file:`).
pub fn site_of(url: &SiteUrl) -> Option<String> {
    let id = site_identity::of(url);
    (!id.registrable.is_empty()).then_some(id.registrable)
}

/// A URL for another app: its scheme is not one a web view handles (`WEB_SCHEMES`). Kept as the
/// web engine gave it (percent-encoded), with the scheme in lower case.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct ExternalUrl(String);

/// Why a string is not an `ExternalUrl`.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ExternalUrlError {
    #[error("not a URL with a scheme")]
    NoScheme,
    #[error("longer than {MAX_EXTERNAL_URL} bytes")]
    TooLong,
    #[error("a blank or a control character")]
    BadCharacter,
    /// A web view's own scheme (`https`, `javascript`, `emblem`, ...).
    #[error("scheme `{0}` is a web scheme")]
    WebScheme(String),
}

impl ExternalUrl {
    /// Reads `s`: `scheme:rest` where the scheme is a letter then letters, digits, `+`, `-`, `.`
    /// (at most 32), not a web scheme; no blank or control character anywhere; at most
    /// `MAX_EXTERNAL_URL` bytes.
    pub fn parse(s: &str) -> Result<ExternalUrl, ExternalUrlError> {
        if s.len() > MAX_EXTERNAL_URL {
            return Err(ExternalUrlError::TooLong);
        }
        if s.chars().any(|c| c.is_control() || c.is_whitespace()) {
            return Err(ExternalUrlError::BadCharacter);
        }
        let (scheme, rest) = s.split_once(':').ok_or(ExternalUrlError::NoScheme)?;
        let mut chars = scheme.chars();
        let good = chars.next().is_some_and(|c| c.is_ascii_alphabetic())
            && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
            && scheme.len() <= MAX_SCHEME;
        if !good {
            return Err(ExternalUrlError::NoScheme);
        }
        let scheme = scheme.to_ascii_lowercase();
        if WEB_SCHEMES.contains(&scheme.as_str()) {
            return Err(ExternalUrlError::WebScheme(scheme));
        }
        Ok(ExternalUrl(format!("{scheme}:{rest}")))
    }

    /// The scheme, lower case (`mailto`).
    pub fn scheme(&self) -> &str {
        self.0.split_once(':').map_or("", |(scheme, _)| scheme)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// `mailto:` and `tel:` open in their app after a gesture without asking; any other scheme
    /// needs the person's yes first.
    pub fn opens_without_asking(&self) -> bool {
        OPEN_WITHOUT_ASKING.contains(&self.scheme())
    }
}

impl fmt::Debug for ExternalUrl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("ExternalUrl").field(&self.0).finish()
    }
}

impl Serialize for ExternalUrl {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for ExternalUrl {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        ExternalUrl::parse(&s).map_err(D::Error::custom)
    }
}

impl JsonSchema for ExternalUrl {
    fn schema_name() -> Cow<'static, str> {
        Cow::Borrowed("ExternalUrl")
    }

    fn json_schema(_generator: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "type": "string",
            "maxLength": MAX_EXTERNAL_URL,
            "description": "A URL for another app (mailto:, tel:, ...): not a web scheme.",
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(s: &str) -> SiteUrl {
        SiteUrl::parse(s).unwrap()
    }

    #[test]
    fn a_blocked_popup_keeps_at_most_two_kib_of_its_address() {
        let mut list = Vec::new();
        let at = |len: usize| {
            let head = "https://ads.example:8443/";
            Some(url(&format!("{head}{}", "x".repeat(len - head.len()))))
        };
        for (n, len) in [(1, 2_048), (2, 2_049), (3, 20 << 20)] {
            push_blocked(
                &mut list,
                BlockedPopup {
                    id: PopupId(n),
                    url: at(len),
                },
            );
        }
        push_blocked(
            &mut list,
            BlockedPopup {
                id: PopupId(4),
                url: None,
            },
        );
        let kept: Vec<Option<usize>> = list
            .iter()
            .map(|p| p.url.as_ref().map(|u| u.as_str().len()))
            .collect();
        // A longer address is stored as the site: it names where the window would have gone.
        assert_eq!(kept, [Some(2_048), Some(25), Some(25), None]);
        assert_eq!(
            list[1].url.as_ref().map(SiteUrl::as_str),
            Some("https://ads.example:8443/")
        );
    }

    /// WA-3: `window.open('https://' + 'a'.repeat(20e6) + '.test/')` blocked: the origin is as long as
    /// the address, so nothing of it is kept (a blocked pop-up with no address), whole or not.
    #[test]
    fn a_blocked_popup_with_a_20_mib_host_keeps_no_address() {
        let mut list = Vec::new();
        let host = SiteUrl::parse(&format!("https://{}.test/", "a".repeat(20 << 20))).unwrap();
        for n in 0..3 {
            push_blocked(
                &mut list,
                BlockedPopup {
                    id: PopupId(n),
                    url: Some(host.clone()),
                },
            );
        }
        assert_eq!(list.len(), 3);
        assert!(list.iter().all(|p| p.url.is_none()));
    }

    #[test]
    fn the_blocked_list_keeps_the_newest_twenty() {
        let mut list = Vec::new();
        for n in 0..25 {
            push_blocked(
                &mut list,
                BlockedPopup {
                    id: PopupId(n),
                    url: Some(url(&format!("https://ads.example/{n}"))),
                },
            );
        }
        assert_eq!(list.len(), BLOCKED_CAP);
        assert_eq!(
            list[0].url.as_ref().map(SiteUrl::as_str),
            Some("https://ads.example/5")
        );
        assert_eq!(
            list[19].url.as_ref().map(SiteUrl::as_str),
            Some("https://ads.example/24")
        );
    }

    #[test]
    fn a_site_is_its_registrable_domain() {
        assert_eq!(
            site_of(&url("https://news.bbc.co.uk/x")),
            Some("bbc.co.uk".to_owned())
        );
        assert_eq!(
            site_of(&url("http://127.0.0.1:8080/")),
            Some("127.0.0.1".to_owned())
        );
        assert_eq!(site_of(&url("about:blank")), None);
    }

    #[test]
    fn external_urls_are_other_apps_schemes() {
        let mail = ExternalUrl::parse("MailTo:someone@example.com?subject=Hi%20there").unwrap();
        assert_eq!(mail.scheme(), "mailto");
        assert_eq!(
            mail.as_str(),
            "mailto:someone@example.com?subject=Hi%20there"
        );
        assert!(mail.opens_without_asking());
        assert!(
            ExternalUrl::parse("tel:+15551234")
                .unwrap()
                .opens_without_asking()
        );
        let zoom = ExternalUrl::parse("zoommtg://zoom.us/join?confno=1").unwrap();
        assert_eq!(zoom.scheme(), "zoommtg");
        assert!(!zoom.opens_without_asking());
    }

    #[test]
    fn web_schemes_and_junk_are_not_external() {
        for web in [
            "https://a.com/",
            "http://a.com/",
            "javascript:alert(1)",
            "JavaScript:alert(1)",
            "data:text/html,x",
            "blob:https://a.com/1",
            "file:///etc/passwd",
            "about:blank",
            "emblem://settings",
        ] {
            assert!(
                matches!(ExternalUrl::parse(web), Err(ExternalUrlError::WebScheme(_))),
                "{web}"
            );
        }
        for junk in [
            "",
            "no-scheme",
            ":x",
            "1tel:5",
            "tel:1 2",
            "tel:1\n2",
            "mailto:\u{7}",
        ] {
            assert!(ExternalUrl::parse(junk).is_err(), "{junk:?}");
        }
        let long = format!("mailto:{}", "a".repeat(MAX_EXTERNAL_URL));
        assert_eq!(ExternalUrl::parse(&long), Err(ExternalUrlError::TooLong));
    }

    #[test]
    fn an_external_url_is_a_checked_string_on_the_wire() {
        let mail = ExternalUrl::parse("mailto:a@b.c").unwrap();
        let json = serde_json::to_value(&mail).unwrap();
        assert_eq!(json, serde_json::json!("mailto:a@b.c"));
        assert_eq!(serde_json::from_value::<ExternalUrl>(json).unwrap(), mail);
        assert!(serde_json::from_value::<ExternalUrl>(serde_json::json!("javascript:x")).is_err());
    }
}
