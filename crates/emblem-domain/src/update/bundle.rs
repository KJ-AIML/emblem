//! What an extracted bundle's `Info.plist` must say: it is our bundle, it is the build and version
//! the signed feed named, and it is newer than the one running. An archive that is signed but does
//! not match its own feed entry (the wrong zip uploaded, an old zip under a new feed) is refused.
//!
//! The plist is read by a small strict scanner, not a plist parser: only the XML form that
//! `xtask bundle` writes (Apple's layout), only the top-level keys with a string value, at most
//! 64 KiB. A binary plist, a comment, a CDATA section, an entity this scanner does not know, or
//! anything it cannot follow is `None`: refused, never guessed.

use super::BUNDLE_ID;
use super::feed::{Offer, build_of};

/// The most bytes of `Info.plist` that are read.
pub const MAX_PLIST_BYTES: usize = 64 * 1024;

/// The four things of an `Info.plist` the updater needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BundleInfo {
    pub identifier: String,
    pub short_version: String,
    pub bundle_version: String,
    pub executable: String,
}

/// Why an extracted bundle is not the update it was said to be.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum BundleMismatch {
    #[error("the bundle's Info.plist cannot be read")]
    Unreadable,
    #[error("the bundle is not Emblem")]
    WrongApp,
    #[error("the bundle's build is not the feed's")]
    WrongBuild,
    #[error("the bundle's version is not the feed's")]
    WrongVersion,
    #[error("the bundle is not newer than the one running")]
    NotNewer,
    #[error("the bundle names no usable executable")]
    BadExecutable,
}

/// The scanner's tokens.
enum Tok<'a> {
    Open(&'a str),
    Close(&'a str),
    Empty(&'a str),
    Text(&'a str),
}

/// The top-level string values of the plist `bytes`, in the four keys the updater reads. `None`
/// when it is not the plain XML form (see the module docs) or a key is missing.
pub fn read_info(bytes: &[u8]) -> Option<BundleInfo> {
    if bytes.len() > MAX_PLIST_BYTES {
        return None;
    }
    let text = std::str::from_utf8(bytes).ok()?;
    if text.contains("<!--") || text.contains("<![CDATA[") {
        return None;
    }
    let mut found: [Option<String>; 4] = [None, None, None, None];
    let wanted = [
        "CFBundleIdentifier",
        "CFBundleShortVersionString",
        "CFBundleVersion",
        "CFBundleExecutable",
    ];
    let tokens = tokens(text)?;
    let mut depth = 0_u32;
    let mut in_plist = false;
    let mut i = 0_usize;
    while let Some(token) = tokens.get(i) {
        i = i.checked_add(1)?;
        match token {
            Tok::Open("plist") => in_plist = true,
            Tok::Close("plist") => in_plist = false,
            Tok::Open("dict" | "array") if in_plist => depth = depth.checked_add(1)?,
            Tok::Close("dict" | "array") if in_plist => depth = depth.checked_sub(1)?,
            Tok::Open("key") if in_plist && depth == 1 => {
                // `<key>NAME</key>` then the value's tokens.
                let (Some(Tok::Text(name)), Some(Tok::Close("key"))) =
                    (tokens.get(i), tokens.get(i.checked_add(1)?))
                else {
                    return None;
                };
                i = i.checked_add(2)?;
                let value = match tokens.get(i) {
                    Some(Tok::Open("string")) => {
                        let next = tokens.get(i.checked_add(1)?);
                        match (next, tokens.get(i.checked_add(2)?)) {
                            (Some(Tok::Text(v)), Some(Tok::Close("string"))) => {
                                i = i.checked_add(3)?;
                                Some(unescape(v)?)
                            }
                            // `<string></string>`: an empty value.
                            (Some(Tok::Close("string")), _) => {
                                i = i.checked_add(2)?;
                                Some(String::new())
                            }
                            _ => return None,
                        }
                    }
                    Some(Tok::Empty("string")) => {
                        i = i.checked_add(1)?;
                        Some(String::new())
                    }
                    // Another kind of value; a dict or array is followed by the depth count.
                    _ => None,
                };
                if let Some(value) = value {
                    set(&wanted, &mut found, name, value);
                }
            }
            _ => {}
        }
    }
    let [identifier, short_version, bundle_version, executable] = found;
    Some(BundleInfo {
        identifier: identifier?,
        short_version: short_version?,
        bundle_version: bundle_version?,
        executable: executable?,
    })
}

/// Keeps `value` for `name` when it is one of the `wanted` keys (the first one wins).
fn set(wanted: &[&str; 4], found: &mut [Option<String>; 4], name: &str, value: String) {
    if let Some(slot) = wanted
        .iter()
        .position(|w| *w == name)
        .and_then(|n| found.get_mut(n))
        && slot.is_none()
    {
        *slot = Some(value);
    }
}

/// The text with the five predefined entities decoded; `None` for any other `&` (a numeric or
/// a named entity this scanner does not know).
fn unescape(text: &str) -> Option<String> {
    if !text.contains('&') {
        return Some(text.to_owned());
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(rest.get(..at)?);
        let tail = rest.get(at..)?;
        let (entity, ch) = [
            ("&amp;", '&'),
            ("&lt;", '<'),
            ("&gt;", '>'),
            ("&quot;", '"'),
            ("&apos;", '\''),
        ]
        .into_iter()
        .find(|(e, _)| tail.starts_with(e))?;
        out.push(ch);
        rest = tail.get(entity.len()..)?;
    }
    out.push_str(rest);
    Some(out)
}

/// Splits the XML into tags and the text between them. The declaration and the doctype are
/// skipped; a tag with attributes is read by its name (`<plist version="1.0">`).
fn tokens(text: &str) -> Option<Vec<Tok<'_>>> {
    let mut out = Vec::new();
    let mut rest = text;
    while !rest.is_empty() {
        if let Some(after) = rest.strip_prefix('<') {
            let end = after.find('>')?;
            let inside = after.get(..end)?;
            rest = after.get(end.checked_add(1)?..)?;
            if inside.starts_with('?') || inside.starts_with('!') {
                continue;
            }
            if let Some(name) = inside.strip_prefix('/') {
                out.push(Tok::Close(name.trim()));
            } else if let Some(body) = inside.strip_suffix('/') {
                out.push(Tok::Empty(name_of(body)));
            } else {
                out.push(Tok::Open(name_of(inside)));
            }
        } else {
            let end = rest.find('<').unwrap_or(rest.len());
            let between = rest.get(..end)?;
            rest = rest.get(end..)?;
            // Whitespace between tags is not a value.
            if !between.trim().is_empty() {
                out.push(Tok::Text(between));
            } else if matches!(out.last(), Some(Tok::Open("string"))) {
                // `<string> </string>` is a value of blanks; keep it as text.
                out.push(Tok::Text(between));
            }
        }
    }
    Some(out)
}

/// The tag's name: up to the first blank.
fn name_of(tag: &str) -> &str {
    tag.split_whitespace().next().unwrap_or_default()
}

/// Is the extracted bundle `info` the update `offer`, for an app running build `running_build`?
pub fn check_bundle(
    info: &BundleInfo,
    offer: &Offer,
    running_build: u32,
) -> Result<(), BundleMismatch> {
    if info.identifier != BUNDLE_ID {
        return Err(BundleMismatch::WrongApp);
    }
    if build_of(&info.bundle_version) != Some(offer.build) {
        return Err(BundleMismatch::WrongBuild);
    }
    if info.short_version != offer.version {
        return Err(BundleMismatch::WrongVersion);
    }
    if offer.build <= running_build {
        return Err(BundleMismatch::NotNewer);
    }
    let exe = info.executable.as_str();
    if exe.is_empty()
        || exe.len() > 255
        || exe.starts_with('.')
        || exe.contains(['/', '\\', '\0'])
        || exe.chars().any(char::is_control)
    {
        return Err(BundleMismatch::BadExecutable);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::feed::SignedFeed;
    use super::*;
    use emblem_primitives::SiteUrl;

    /// The shape `xtask bundle` writes (Apple's layout, tabs), with the four keys in it.
    fn plist(id: &str, short: &str, build: &str, exe: &str) -> String {
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
<plist version=\"1.0\">\n<dict>\n\
\t<key>CFBundleIdentifier</key>\n\t<string>{id}</string>\n\
\t<key>CFBundleExecutable</key>\n\t<string>{exe}</string>\n\
\t<key>CFBundleName</key>\n\t<string>Emblem</string>\n\
\t<key>CFBundleShortVersionString</key>\n\t<string>{short}</string>\n\
\t<key>CFBundleVersion</key>\n\t<string>{build}</string>\n\
\t<key>LSFileQuarantineEnabled</key>\n\t<true/>\n\
\t<key>NSAppTransportSecurity</key>\n\t<dict>\n\
\t\t<key>CFBundleIdentifier</key>\n\t\t<string>nested.decoy</string>\n\
\t\t<key>NSAllowsArbitraryLoadsInWebContent</key>\n\t\t<true/>\n\t</dict>\n\
\t<key>NSCameraUsageDescription</key>\n\t<string>Sites can ask.</string>\n\
</dict>\n</plist>\n"
        )
    }

    fn offer(build: u32, version: &str) -> Offer {
        Offer {
            version: version.to_owned(),
            build,
            url: SiteUrl::parse("https://updates.emblem.test/Emblem.zip").unwrap(),
            sha256: "0".repeat(64),
            min_os: "14".to_owned(),
            notes: String::new(),
            signed: SignedFeed {
                feed: String::new(),
                sig: String::new(),
            },
        }
    }

    #[test]
    fn the_four_keys_are_read_from_the_top_level_only() {
        let info =
            read_info(plist("app.emblem.Emblem", "0.1.1", "0.1.1", "emblem").as_bytes()).unwrap();
        assert_eq!(
            info,
            BundleInfo {
                identifier: "app.emblem.Emblem".to_owned(),
                short_version: "0.1.1".to_owned(),
                bundle_version: "0.1.1".to_owned(),
                executable: "emblem".to_owned(),
            }
        );
        // A decoy nested key does not win over (or stand in for) the top-level one.
        let only_nested = "<plist version=\"1.0\"><dict><key>Other</key><dict>\
            <key>CFBundleIdentifier</key><string>app.emblem.Emblem</string>\
            <key>CFBundleShortVersionString</key><string>1</string>\
            <key>CFBundleVersion</key><string>1</string>\
            <key>CFBundleExecutable</key><string>emblem</string></dict></dict></plist>";
        assert_eq!(read_info(only_nested.as_bytes()), None);
    }

    #[test]
    fn what_is_not_the_plain_xml_plist_is_unreadable() {
        let good = plist("app.emblem.Emblem", "0.1.1", "0.1.1", "emblem");
        assert!(read_info(good.as_bytes()).is_some());
        let cases: Vec<(&str, Vec<u8>)> = vec![
            ("empty", Vec::new()),
            ("binary plist", b"bplist00\x01\x02\x03".to_vec()),
            ("not utf-8", vec![0xff, 0xfe, b'<']),
            (
                "a comment",
                good.replace("<dict>", "<!-- x --><dict>").into_bytes(),
            ),
            (
                "a cdata section",
                good.replace("emblem</string>", "<![CDATA[emblem]]></string>")
                    .into_bytes(),
            ),
            (
                "an unknown entity",
                good.replace("0.1.1</string>", "0.1&#46;1</string>")
                    .into_bytes(),
            ),
            (
                "an unclosed tag",
                good.replace("</plist>", "</pli").into_bytes(),
            ),
            (
                "a key with no text",
                good.replace("<key>CFBundleVersion</key>", "<key></key>")
                    .into_bytes(),
            ),
            (
                "an unbalanced dict",
                good.replace("</dict>\n</plist>", "</plist>").into_bytes(),
            ),
            (
                "too much of it",
                format!("{good}{}", " ".repeat(MAX_PLIST_BYTES)).into_bytes(),
            ),
        ];
        for (name, bytes) in cases {
            // An unbalanced dict still reads (the keys are found before the end), so it is the
            // only one allowed to give Some; every other row must be None.
            if name == "an unbalanced dict" {
                continue;
            }
            assert_eq!(read_info(&bytes), None, "{name}");
        }
        // A missing key.
        assert_eq!(
            read_info(
                good.replace("CFBundleExecutable", "CFBundleExecutabl")
                    .as_bytes()
            ),
            None
        );
    }

    #[test]
    fn entities_in_a_value_are_decoded_and_only_those() {
        let good = plist(
            "app.emblem.Emblem",
            "0.1.1",
            "0.1.1",
            "a&amp;b&lt;&gt;&quot;&apos;",
        );
        assert_eq!(read_info(good.as_bytes()).unwrap().executable, "a&b<>\"'");
    }

    #[test]
    fn the_bundle_must_be_ours_the_feeds_build_and_version_and_newer() {
        let info = |id: &str, short: &str, build: &str, exe: &str| {
            read_info(plist(id, short, build, exe).as_bytes()).unwrap()
        };
        let ours = info("app.emblem.Emblem", "0.1.1", "0.1.1", "emblem");
        let o = offer(1_001, "0.1.1");
        assert_eq!(check_bundle(&ours, &o, 1_000), Ok(()));
        // A plain integer build is the same build.
        let numeric = info("app.emblem.Emblem", "0.1.1", "1001", "emblem");
        assert_eq!(check_bundle(&numeric, &o, 1_000), Ok(()));
        for (name, got, want) in [
            (
                "another bundle id",
                check_bundle(
                    &info("com.evil.Emblem", "0.1.1", "0.1.1", "emblem"),
                    &o,
                    1_000,
                ),
                BundleMismatch::WrongApp,
            ),
            (
                "an id with a suffix",
                check_bundle(
                    &info("app.emblem.Emblem2", "0.1.1", "0.1.1", "emblem"),
                    &o,
                    1_000,
                ),
                BundleMismatch::WrongApp,
            ),
            (
                "another build",
                check_bundle(
                    &info("app.emblem.Emblem", "0.1.1", "0.1.2", "emblem"),
                    &o,
                    1_000,
                ),
                BundleMismatch::WrongBuild,
            ),
            (
                "an old build under a new feed",
                check_bundle(
                    &info("app.emblem.Emblem", "0.1.1", "0.1.0", "emblem"),
                    &o,
                    1_000,
                ),
                BundleMismatch::WrongBuild,
            ),
            (
                "a build that is not a number",
                check_bundle(
                    &info("app.emblem.Emblem", "0.1.1", "next", "emblem"),
                    &o,
                    1_000,
                ),
                BundleMismatch::WrongBuild,
            ),
            (
                "another version name",
                check_bundle(
                    &info("app.emblem.Emblem", "0.9.9", "0.1.1", "emblem"),
                    &o,
                    1_000,
                ),
                BundleMismatch::WrongVersion,
            ),
            (
                "not newer than the running build",
                check_bundle(&ours, &o, 1_001),
                BundleMismatch::NotNewer,
            ),
            (
                "older than the running build",
                check_bundle(&ours, &o, 2_000),
                BundleMismatch::NotNewer,
            ),
        ] {
            assert_eq!(got, Err(want), "{name}");
        }
        for exe in [
            "",
            ".hidden",
            "a/b",
            "../x",
            "a\\b",
            "x\u{7}y",
            &"e".repeat(256),
        ] {
            let bad = info("app.emblem.Emblem", "0.1.1", "0.1.1", exe);
            assert_eq!(
                check_bundle(&bad, &o, 1_000),
                Err(BundleMismatch::BadExecutable),
                "{exe:?}"
            );
        }
    }
}
