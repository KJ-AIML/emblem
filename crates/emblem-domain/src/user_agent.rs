//! The user-agent application name: the text WebKit adds to the user agent
//! (`WKWebViewConfiguration.applicationNameForUserAgent`), so that sites see a Safari and serve
//! what they serve Safari: `Version/<major>.<minor> Safari/605.1.15`.
//!
//! The version is the installed Safari's `CFBundleShortVersionString`, read by the platform layer
//! (Task 15); this only formats it. `605.1.15` is the WebKit build token that Safari has sent in
//! every version since 2018, and it stays frozen on purpose.

/// Safari's frozen WebKit build token.
const WEBKIT_TOKEN: &str = "605.1.15";

/// What WebKit on macOS puts before the application name (frozen by Apple since 2020: the OS
/// version and the WebKit build never change in it).
const WEBKIT_PREFIX: &str =
    "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko)";

/// What to use when Safari's version cannot be read (or is not a version).
const FALLBACK: (u16, u16) = (26, 0);

/// `Version/<major>.<minor> Safari/605.1.15` for `safari_version` (`17.4`, `18.2.1` and `26`
/// give 17.4, 18.2 and 26.0), or for 26.0 when there is none or it is not up to three numbers
/// with dots between them (as Apple documents the key).
pub fn application_name(safari_version: Option<&str>) -> String {
    let (major, minor) = safari_version.and_then(parse).unwrap_or(FALLBACK);
    format!("Version/{major}.{minor} Safari/{WEBKIT_TOKEN}")
}

/// The whole user agent a page's requests carry: WebKit's frozen prefix and
/// `application_name(safari_version)`. Emblem's own requests (`emblem-net`) send the same, so a
/// server cannot tell an icon request from the page's (no fingerprint of its own).
pub fn full(safari_version: Option<&str>) -> String {
    format!("{WEBKIT_PREFIX} {}", application_name(safari_version))
}

/// `major[.minor[.patch]]`, each a number of 1 to 4 digits; the patch is checked and dropped.
fn parse(text: &str) -> Option<(u16, u16)> {
    let mut parts = text.trim().split('.');
    let major = number(parts.next()?)?;
    let minor = parts.next().map_or(Some(0), number)?;
    if let Some(patch) = parts.next() {
        number(patch)?;
    }
    parts.next().is_none().then_some((major, minor))
}

fn number(part: &str) -> Option<u16> {
    if !(1..=4).contains(&part.len()) || !part.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    part.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_full_user_agent_is_safaris() {
        assert_eq!(
            full(Some("26.1")),
            "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 \
             (KHTML, like Gecko) Version/26.1 Safari/605.1.15"
        );
        assert!(full(None).ends_with(&application_name(None)));
    }

    #[test]
    fn ua_uses_safari_version() {
        assert_eq!(
            application_name(Some("17.4")),
            "Version/17.4 Safari/605.1.15"
        );
        assert_eq!(
            application_name(Some("26.0")),
            "Version/26.0 Safari/605.1.15"
        );
        assert_eq!(
            application_name(Some("18.6")),
            "Version/18.6 Safari/605.1.15"
        );
    }

    #[test]
    fn ua_fallback() {
        assert_eq!(application_name(None), "Version/26.0 Safari/605.1.15");
    }

    #[test]
    fn a_patch_number_is_dropped_and_a_missing_minor_is_zero() {
        assert_eq!(
            application_name(Some("18.2.1")),
            "Version/18.2 Safari/605.1.15"
        );
        assert_eq!(application_name(Some("26")), "Version/26.0 Safari/605.1.15");
        assert_eq!(
            application_name(Some("  17.4\n")),
            "Version/17.4 Safari/605.1.15"
        );
    }

    #[test]
    fn anything_else_falls_back() {
        for bad in [
            "",
            " ",
            "abc",
            ".",
            ".5",
            "17.",
            "17..4",
            "17.x",
            "-1",
            "17.4b1",
            "1.2.3.4",
            "17,4",
            "Version/17.4",
            "17.4 Safari/605.1.15",
            "99999.0",
            "17.99999",
            "\u{ff11}\u{ff17}.\u{ff14}",
            "17.4\n18",
        ] {
            assert_eq!(
                application_name(Some(bad)),
                "Version/26.0 Safari/605.1.15",
                "{bad:?}"
            );
        }
    }

    #[test]
    fn the_name_never_carries_what_it_was_given_beyond_digits() {
        let name = application_name(Some("17.4"));
        assert!(
            name.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b" ./".contains(&b))
        );
    }
}
