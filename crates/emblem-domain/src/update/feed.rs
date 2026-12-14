//! The feed (`appcast.json`) and the checks on it. See the module docs of `update`.

use std::io::Read;

use emblem_primitives::SiteUrl;
use minisign_verify::{PublicKey, Signature};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use super::state::is_loopback;

/// The most bytes a feed may have: checked before anything is parsed.
pub const MAX_FEED_BYTES: usize = 64 * 1024;
/// The most bytes a signature file may have: checked before anything is parsed.
pub const MAX_SIG_BYTES: usize = 1024;
/// The most characters the archive's address may have.
pub const MAX_URL_CHARS: usize = 2_048;
/// The most characters a version may have.
pub const MAX_VERSION_CHARS: usize = 32;
/// The most characters of the notes that are kept (the rest is cut).
pub const MAX_NOTES_CHARS: usize = 2_000;
/// The most bytes an archive may have: the download stops there, and what was written is deleted.
pub const MAX_ARCHIVE_BYTES: u64 = 64 * 1024 * 1024;

/// Why a feed or an archive is refused. Every one of them means "do not install, and the app keeps
/// working".
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum UpdateError {
    /// The signature is not Emblem's: another key, a signature for other bytes, one that does not
    /// decode, a legacy (not prehashed) one, or no usable key at all.
    #[error("the signature does not match")]
    BadSignature,
    /// The archive's SHA-256 is not the one the signed feed names.
    #[error("the archive does not match its checksum")]
    BadHash,
    /// The feed names a build older than the one running (a replayed old feed).
    #[error("the update is older than this version")]
    Older,
    /// Not the feed it should be: too large, not JSON, a field missing or out of its bounds.
    #[error("the feed is not readable")]
    Malformed,
    /// The archive's address is not https, has credentials, or is not on the feed's own host.
    #[error("the update is not on the feed's host")]
    WrongHost,
    /// The archive is larger than `MAX_ARCHIVE_BYTES`.
    #[error("the archive is too large")]
    TooLarge,
    /// The archive could not be read (the reader failed): not a verdict on the archive.
    #[error("the archive could not be read")]
    Unreadable,
}

/// An OS version: `14`, `14.2`, `27.2.1` (macOS) or `10.0.19045` (Windows). Compared field by field.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct OsVersion {
    pub major: u32,
    pub minor: u32,
    pub patch: u32,
}

impl OsVersion {
    /// One to three dotted numbers of at most six digits each (`14`, `14.0`, `27.2.1`,
    /// `10.0.19045`); anything else (empty parts, a sign, a letter, a fourth part) is `None`.
    pub fn parse(text: &str) -> Option<OsVersion> {
        let mut parts = [0_u32; 3];
        let mut count = 0_usize;
        for part in text.split('.') {
            let slot = parts.get_mut(count)?;
            if part.is_empty() || part.len() > 6 || !part.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            *slot = part.parse().ok()?;
            count = count.checked_add(1)?;
        }
        let [major, minor, patch] = parts;
        (count >= 1).then_some(OsVersion {
            major,
            minor,
            patch,
        })
    }
}

impl std::fmt::Display for OsVersion {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.patch != 0 {
            write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
        } else {
            write!(f, "{}.{}", self.major, self.minor)
        }
    }
}

/// What is running: the version the person reads, the build that decides what is newer, and the
/// macOS it runs on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Running {
    pub version: String,
    pub build: u32,
    pub os: OsVersion,
}

/// What a feed's signature and address are checked against.
#[derive(Debug, Clone, Copy)]
pub struct Trust<'a> {
    /// The minisign public key: the base64 line of a `.pub` file.
    pub key: &'a str,
    /// The feed's own address: the archive must be on its host and port.
    pub feed: &'a SiteUrl,
    /// A test world only: plain `http` is accepted for a loopback host. Never true in a release
    /// build (the app cannot make it so), and the network crate refuses it there too.
    pub loopback_http: bool,
}

/// The feed and its signature exactly as they came (text; the signature covers these bytes). Kept
/// so the stager and the swap can check them again from scratch.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignedFeed {
    pub feed: String,
    pub sig: String,
}

impl std::fmt::Debug for SignedFeed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Lengths only: the text is up to 65 KiB and is not for logs.
        write!(
            f,
            "SignedFeed({} + {} bytes)",
            self.feed.len(),
            self.sig.len()
        )
    }
}

/// A newer build the signed feed offers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Offer {
    /// The version the person reads (`0.1.1`): digits and dots, at most 32 characters.
    pub version: String,
    /// The build number: higher than the running one.
    pub build: u32,
    /// The archive, on the feed's host.
    pub url: SiteUrl,
    /// The archive's SHA-256, 64 lower-case hex digits.
    pub sha256: String,
    /// The macOS it needs (never above the one running: that is `Checked::NeedsNewerMacOs`).
    pub min_os: String,
    /// What is new, as plain text (at most `MAX_NOTES_CHARS`; never markup).
    pub notes: String,
    /// The feed and signature this came from.
    pub signed: SignedFeed,
}

impl Offer {
    /// The address of the archive's own signature: the archive's address with `.minisig` after it.
    pub fn signature_url(&self) -> Option<SiteUrl> {
        SiteUrl::parse(&format!("{}.minisig", self.url.as_str())).ok()
    }
}

/// What a valid, signed feed comes to for the running app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Checked {
    /// The feed names the build that is running.
    UpToDate,
    /// A newer build exists but needs a newer macOS than this one (`min_os`, as the feed wrote it).
    NeedsNewerMacOs { min_os: String },
    /// A newer build this Mac can run.
    Offer(Box<Offer>),
}

impl Checked {
    /// The offer, if there is one: the plan's `Result<Option<Offer>, _>`.
    pub fn into_offer(self) -> Option<Offer> {
        match self {
            Checked::Offer(offer) => Some(*offer),
            Checked::UpToDate | Checked::NeedsNewerMacOs { .. } => None,
        }
    }
}

/// The build a `CFBundleVersion` is: a plain positive integer is itself; a dotted `a.b.c` (or
/// `a.b`, or `a`, each part under 1,000) is `a * 1,000,000 + b * 1,000 + c`, because `xtask
/// bundle` writes the workspace version there. `0` and anything else is `None`.
pub fn build_of(cf_bundle_version: &str) -> Option<u32> {
    let text = cf_bundle_version.trim();
    if text.is_empty() || text.len() > MAX_VERSION_CHARS {
        return None;
    }
    if !text.contains('.') {
        return text
            .bytes()
            .all(|b| b.is_ascii_digit())
            .then(|| text.parse::<u32>().ok())
            .flatten()
            .filter(|b| *b > 0);
    }
    let mut parts = [0_u32; 3];
    let mut count = 0_usize;
    for part in text.split('.') {
        let slot = parts.get_mut(count)?;
        if part.is_empty() || part.len() > 3 || !part.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        *slot = part.parse().ok()?;
        count = count.checked_add(1)?;
    }
    let [major, minor, patch] = parts;
    major
        .checked_mul(1_000_000)?
        .checked_add(minor.checked_mul(1_000)?)?
        .checked_add(patch)
        .filter(|b| *b > 0)
}

/// Checks the signed feed `feed` + `sig` for the running app. See the module docs of `update` for
/// the order. Nothing in the feed is believed before its signature is.
pub fn check(
    feed: &[u8],
    sig: &[u8],
    trust: &Trust<'_>,
    running: &Running,
) -> Result<Checked, UpdateError> {
    // 1. The bounds, before anything is parsed or copied.
    if feed.len() > MAX_FEED_BYTES || sig.len() > MAX_SIG_BYTES {
        return Err(UpdateError::Malformed);
    }
    // 2. The signature over the exact bytes, with the key we ship. Prehashed mode only.
    let (public, signature) = key_and_signature(trust.key, sig)?;
    public
        .verify(feed, &signature, false)
        .map_err(|_| UpdateError::BadSignature)?;
    // 3. Now the bytes are Emblem's: read them, strictly.
    let value: Value = serde_json::from_slice(feed).map_err(|_| UpdateError::Malformed)?;
    let fields = value.as_object().ok_or(UpdateError::Malformed)?;
    let version = version_field(fields)?;
    let build = build_field(fields)?;
    let url_text = text_field(fields, "url")?;
    if url_text.chars().count() > MAX_URL_CHARS || url_text.contains(['?', '#']) {
        return Err(UpdateError::Malformed);
    }
    let url = SiteUrl::parse(url_text).map_err(|_| UpdateError::Malformed)?;
    let sha256 = sha256_field(fields)?;
    let min_os_text = text_field(fields, "min_os")?;
    let min_os = OsVersion::parse(min_os_text).ok_or(UpdateError::Malformed)?;
    let notes = notes_field(fields)?;
    // 4. The address: https (or a test world's loopback http), no credentials, the feed's own
    //    host and port.
    same_service(&url, trust)?;
    // 5. The build: never an older one.
    if build < running.build {
        return Err(UpdateError::Older);
    }
    if build == running.build {
        return Ok(Checked::UpToDate);
    }
    // 6. The macOS it needs.
    if min_os > running.os {
        return Ok(Checked::NeedsNewerMacOs {
            min_os: min_os_text.to_owned(),
        });
    }
    let (Ok(feed_text), Ok(sig_text)) = (std::str::from_utf8(feed), std::str::from_utf8(sig))
    else {
        return Err(UpdateError::Malformed);
    };
    Ok(Checked::Offer(Box::new(Offer {
        version,
        build,
        url,
        sha256,
        min_os: min_os_text.to_owned(),
        notes,
        signed: SignedFeed {
            feed: feed_text.to_owned(),
            sig: sig_text.to_owned(),
        },
    })))
}

/// The key and the signature, or `BadSignature` for any that cannot be used (bad base64, a wrong
/// length, an algorithm this verifier does not know, text that is not UTF-8).
fn key_and_signature(key: &str, sig: &[u8]) -> Result<(PublicKey, Signature), UpdateError> {
    let public = PublicKey::from_base64(key.trim()).map_err(|_| UpdateError::BadSignature)?;
    let text = std::str::from_utf8(sig).map_err(|_| UpdateError::BadSignature)?;
    let signature = Signature::decode(text).map_err(|_| UpdateError::BadSignature)?;
    Ok((public, signature))
}

/// A field that must be present and a string.
fn text_field<'a>(fields: &'a Map<String, Value>, name: &str) -> Result<&'a str, UpdateError> {
    fields
        .get(name)
        .and_then(Value::as_str)
        .ok_or(UpdateError::Malformed)
}

/// `version`: digits and dots, at most 32 characters, no empty part.
fn version_field(fields: &Map<String, Value>) -> Result<String, UpdateError> {
    let text = text_field(fields, "version")?;
    let ok = !text.is_empty()
        && text.len() <= MAX_VERSION_CHARS
        && text.split('.').all(|part| {
            !part.is_empty() && part.len() <= 9 && part.bytes().all(|b| b.is_ascii_digit())
        });
    if ok {
        Ok(text.to_owned())
    } else {
        Err(UpdateError::Malformed)
    }
}

/// `build`: a JSON integer from 1 to `u32::MAX` (a string, a fraction, a negative number or a
/// larger one is `Malformed`).
fn build_field(fields: &Map<String, Value>) -> Result<u32, UpdateError> {
    fields
        .get("build")
        .and_then(Value::as_u64)
        .and_then(|n| u32::try_from(n).ok())
        .filter(|n| *n > 0)
        .ok_or(UpdateError::Malformed)
}

/// `sha256`: exactly 64 hex digits, kept in lower case.
fn sha256_field(fields: &Map<String, Value>) -> Result<String, UpdateError> {
    let text = text_field(fields, "sha256")?;
    if text.len() == 64 && text.bytes().all(|b| b.is_ascii_hexdigit()) {
        Ok(text.to_ascii_lowercase())
    } else {
        Err(UpdateError::Malformed)
    }
}

/// `notes`: optional, text; line breaks kept, tabs turned into blanks, other control characters
/// dropped, cut to `MAX_NOTES_CHARS`. It is shown as plain text and never as markup.
fn notes_field(fields: &Map<String, Value>) -> Result<String, UpdateError> {
    let Some(value) = fields.get("notes") else {
        return Ok(String::new());
    };
    let text = value.as_str().ok_or(UpdateError::Malformed)?;
    Ok(text
        .chars()
        .filter_map(|c| match c {
            '\n' => Some('\n'),
            '\t' => Some(' '),
            c if c.is_control() => None,
            c => Some(c),
        })
        .take(MAX_NOTES_CHARS)
        .collect())
}

/// The archive's address must be https (or, in a test world, plain http to a loopback host), carry
/// no credentials, and be on the feed's own host and port: a sibling subdomain is another host.
fn same_service(url: &SiteUrl, trust: &Trust<'_>) -> Result<(), UpdateError> {
    let host = url.host_str().ok_or(UpdateError::WrongHost)?;
    let scheme_ok = url.scheme() == "https"
        || (trust.loopback_http && url.scheme() == "http" && is_loopback(host));
    let feed_host = trust.feed.host_str().ok_or(UpdateError::WrongHost)?;
    if scheme_ok
        && !url.has_credentials()
        && host.eq_ignore_ascii_case(feed_host)
        && url.port_or_known_default() == trust.feed.port_or_known_default()
    {
        Ok(())
    } else {
        Err(UpdateError::WrongHost)
    }
}

/// Checks an archive against the signed feed that offered it: its size (at most
/// `MAX_ARCHIVE_BYTES`), its SHA-256 (`BadHash`), then the minisign signature `sig` over its
/// bytes (`BadSignature`). `archive` is read in chunks; nothing is held whole. Returns the bytes
/// read.
pub fn verify_archive(
    mut archive: impl Read,
    offer: &Offer,
    key: &str,
    sig: &[u8],
) -> Result<u64, UpdateError> {
    if sig.len() > MAX_SIG_BYTES {
        return Err(UpdateError::Malformed);
    }
    let (public, signature) = key_and_signature(key, sig)?;
    // The stream verifier takes prehashed signatures only (a legacy one cannot be streamed).
    let mut stream = public
        .verify_stream(&signature)
        .map_err(|_| UpdateError::BadSignature)?;
    let mut sha = Sha256::new();
    let mut chunk = vec![0_u8; 64 * 1024];
    let mut total = 0_u64;
    loop {
        let n = match archive.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return Err(UpdateError::Unreadable),
        };
        total = total.saturating_add(u64::try_from(n).unwrap_or(u64::MAX));
        if total > MAX_ARCHIVE_BYTES {
            return Err(UpdateError::TooLarge);
        }
        let read = chunk.get(..n).unwrap_or_default();
        sha.update(read);
        stream.update(read);
    }
    if to_hex(&sha.finalize()) != offer.sha256 {
        return Err(UpdateError::BadHash);
    }
    stream.finalize().map_err(|_| UpdateError::BadSignature)?;
    Ok(total)
}

/// Lower-case hex of `bytes`.
pub fn to_hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len().saturating_mul(2));
    for b in bytes {
        out.push(char::from(
            *DIGITS.get(usize::from(b >> 4)).unwrap_or(&b'0'),
        ));
        out.push(char::from(
            *DIGITS.get(usize::from(b & 15)).unwrap_or(&b'0'),
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::super::testsign::TestSigner;
    use super::*;
    use serde_json::{Value, json};

    const FEED_URL: &str = "https://updates.emblem.test/appcast.json";
    const ARCHIVE_URL: &str = "https://updates.emblem.test/Emblem-0.1.1.zip";

    fn feed_url() -> SiteUrl {
        SiteUrl::parse(FEED_URL).unwrap()
    }

    fn running() -> Running {
        Running {
            version: "0.1.0".to_owned(),
            build: 1_000,
            os: OsVersion::parse("15.2").unwrap(),
        }
    }

    fn good() -> Value {
        json!({
            "version": "0.1.1",
            "build": 1001,
            "url": ARCHIVE_URL,
            "sha256": "ab".repeat(32),
            "min_os": "14.0",
            "notes": "Fixes things.",
        })
    }

    /// `feed` signed with `signer`, checked against `key` for the running app.
    fn check_with(
        signer: &TestSigner,
        key: &str,
        feed: &[u8],
        loopback_http: bool,
    ) -> Result<Checked, UpdateError> {
        let sig = signer.sign(feed).unwrap();
        let url = feed_url();
        check(
            feed,
            sig.as_bytes(),
            &Trust {
                key,
                feed: &url,
                loopback_http,
            },
            &running(),
        )
    }

    fn check_json(value: &Value) -> Result<Checked, UpdateError> {
        let signer = TestSigner::generate().unwrap();
        check_with(
            &signer,
            signer.public_key(),
            value.to_string().as_bytes(),
            false,
        )
    }

    fn with(field: &str, to: Value) -> Value {
        let mut v = good();
        v[field] = to;
        v
    }

    fn without(field: &str) -> Value {
        let mut v = good();
        if let Some(o) = v.as_object_mut() {
            o.remove(field);
        }
        v
    }

    #[test]
    fn a_good_feed_is_an_offer() {
        let checked = check_json(&good()).unwrap();
        let Checked::Offer(offer) = checked else {
            panic!("not an offer: {checked:?}");
        };
        assert_eq!(offer.version, "0.1.1");
        assert_eq!(offer.build, 1001);
        assert_eq!(offer.url.as_str(), ARCHIVE_URL);
        assert_eq!(offer.sha256, "ab".repeat(32));
        assert_eq!(offer.min_os, "14.0");
        assert_eq!(offer.notes, "Fixes things.");
        assert_eq!(
            offer.signature_url().unwrap().as_str(),
            "https://updates.emblem.test/Emblem-0.1.1.zip.minisig"
        );
        assert!(offer.signed.feed.contains("\"build\":1001"));
        assert!(offer.signed.sig.starts_with("untrusted comment:"));
    }

    /// The plan's `bad_update_rejected` (Review Focus 5) as a table: every way a feed can be wrong
    /// is its own row, and each is refused with its own error.
    #[test]
    fn bad_update_rejected() {
        let long = |n: usize| "a".repeat(n);
        let rows: Vec<(&str, Value, UpdateError)> = vec![
            // The address.
            (
                "wrong host",
                with("url", json!("https://evil.test/Emblem.zip")),
                UpdateError::WrongHost,
            ),
            (
                "http url",
                with("url", json!("http://updates.emblem.test/Emblem.zip")),
                UpdateError::WrongHost,
            ),
            (
                "credentials in the url",
                with(
                    "url",
                    json!("https://user:pw@updates.emblem.test/Emblem.zip"),
                ),
                UpdateError::WrongHost,
            ),
            (
                "user name alone in the url",
                with("url", json!("https://user@updates.emblem.test/Emblem.zip")),
                UpdateError::WrongHost,
            ),
            (
                "a sibling subdomain of the feed host",
                with("url", json!("https://cdn.updates.emblem.test/Emblem.zip")),
                UpdateError::WrongHost,
            ),
            (
                "the feed host as a prefix of another",
                with(
                    "url",
                    json!("https://updates.emblem.test.evil.test/Emblem.zip"),
                ),
                UpdateError::WrongHost,
            ),
            (
                "another port on the feed host",
                with("url", json!("https://updates.emblem.test:8443/Emblem.zip")),
                UpdateError::WrongHost,
            ),
            (
                "a file url",
                with("url", json!("file:///tmp/Emblem.zip")),
                UpdateError::WrongHost,
            ),
            // The build.
            (
                "an older build",
                with("build", json!(999)),
                UpdateError::Older,
            ),
            (
                "build zero is older than a running build",
                with("build", json!(0)),
                UpdateError::Malformed,
            ),
            // The bounds.
            (
                "build as a string",
                with("build", json!("1001")),
                UpdateError::Malformed,
            ),
            (
                "build as a negative number",
                with("build", json!(-5)),
                UpdateError::Malformed,
            ),
            (
                "build as a fraction",
                with("build", json!(1001.5)),
                UpdateError::Malformed,
            ),
            (
                "build past u32::MAX",
                with("build", json!(u64::from(u32::MAX) + 1)),
                UpdateError::Malformed,
            ),
            (
                "a huge build",
                with("build", json!(u64::MAX)),
                UpdateError::Malformed,
            ),
            (
                "version with a letter",
                with("version", json!("0.1.1-beta")),
                UpdateError::Malformed,
            ),
            (
                "version with markup",
                with("version", json!("<b>1</b>")),
                UpdateError::Malformed,
            ),
            (
                "an empty version",
                with("version", json!("")),
                UpdateError::Malformed,
            ),
            (
                "version with empty parts",
                with("version", json!("1..2")),
                UpdateError::Malformed,
            ),
            (
                "a version of 33 characters",
                with("version", json!(format!("1.{}", "1".repeat(31)))),
                UpdateError::Malformed,
            ),
            (
                "an url of 2,049 characters",
                with(
                    "url",
                    json!(format!("https://updates.emblem.test/{}", long(2_021))),
                ),
                UpdateError::Malformed,
            ),
            (
                "an url that is not an url",
                with("url", json!("not a url")),
                UpdateError::Malformed,
            ),
            (
                "an url with a query",
                with("url", json!("https://updates.emblem.test/Emblem.zip?x=1")),
                UpdateError::Malformed,
            ),
            (
                "an url with a fragment",
                with("url", json!("https://updates.emblem.test/Emblem.zip#x")),
                UpdateError::Malformed,
            ),
            (
                "a sha256 of 63 digits",
                with("sha256", json!("a".repeat(63))),
                UpdateError::Malformed,
            ),
            (
                "a sha256 of 65 digits",
                with("sha256", json!("a".repeat(65))),
                UpdateError::Malformed,
            ),
            (
                "a sha256 that is not hex",
                with("sha256", json!(format!("{}g", "a".repeat(63)))),
                UpdateError::Malformed,
            ),
            (
                "a min_os that is not a number",
                with("min_os", json!("fourteen")),
                UpdateError::Malformed,
            ),
            (
                "a min_os with four parts",
                with("min_os", json!("14.0.1.2")),
                UpdateError::Malformed,
            ),
            (
                "notes that are not text",
                with("notes", json!(5)),
                UpdateError::Malformed,
            ),
            // A missing field.
            ("no version", without("version"), UpdateError::Malformed),
            ("no build", without("build"), UpdateError::Malformed),
            ("no url", without("url"), UpdateError::Malformed),
            ("no sha256", without("sha256"), UpdateError::Malformed),
            ("no min_os", without("min_os"), UpdateError::Malformed),
            ("not an object", json!([1, 2, 3]), UpdateError::Malformed),
        ];
        for (name, feed, want) in rows {
            assert_eq!(check_json(&feed), Err(want), "{name}: {feed}");
        }
    }

    #[test]
    fn a_wrong_signature_is_a_bad_signature_and_nothing_else_is_looked_at() {
        let signer = TestSigner::generate().unwrap();
        let other = TestSigner::generate().unwrap();
        let feed = good().to_string();
        // Another key signed it.
        assert_eq!(
            check_with(&other, signer.public_key(), feed.as_bytes(), false),
            Err(UpdateError::BadSignature)
        );
        // The right key signed other bytes.
        let url = feed_url();
        let sig = signer.sign(b"something else").unwrap();
        let trust = Trust {
            key: signer.public_key(),
            feed: &url,
            loopback_http: false,
        };
        assert_eq!(
            check(feed.as_bytes(), sig.as_bytes(), &trust, &running()),
            Err(UpdateError::BadSignature)
        );
        // One byte of the feed changed after signing: a valid signature of the old bytes.
        let sig = signer.sign(feed.as_bytes()).unwrap();
        let mut tampered = feed.clone().into_bytes();
        if let Some(b) = tampered.iter_mut().find(|b| **b == b'1') {
            *b = b'2';
        }
        assert_eq!(
            check(&tampered, sig.as_bytes(), &trust, &running()),
            Err(UpdateError::BadSignature)
        );
        // A feed that is not even JSON, with a bad signature, is a bad signature first: nothing in
        // it is parsed before the signature holds.
        assert_eq!(
            check(b"{ not json", sig.as_bytes(), &trust, &running()),
            Err(UpdateError::BadSignature)
        );
        // And a wrong host, an old build, whatever it says: never reached.
        let hostile = with("url", json!("https://evil.test/x.zip")).to_string();
        assert_eq!(
            check_with(&other, signer.public_key(), hostile.as_bytes(), false),
            Err(UpdateError::BadSignature)
        );
    }

    #[test]
    fn a_truncated_or_odd_signature_is_a_bad_signature() {
        let signer = TestSigner::generate().unwrap();
        let url = feed_url();
        let trust = Trust {
            key: signer.public_key(),
            feed: &url,
            loopback_http: false,
        };
        let feed = good().to_string();
        let sig = signer.sign(feed.as_bytes()).unwrap();
        let lines: Vec<&str> = sig.lines().collect();
        let cases: Vec<(&str, String)> = vec![
            ("empty", String::new()),
            ("one line", lines[..1].join("\n")),
            ("two lines", lines[..2].join("\n")),
            ("three lines", lines[..3].join("\n")),
            ("cut in the middle", sig[..sig.len() / 2].to_owned()),
            ("cut a byte short", sig[..sig.len() - 3].to_owned()),
            ("garbage", "this is not a signature".to_owned()),
            ("not text", "\u{0}\u{1}\u{2}".to_owned()),
        ];
        for (name, text) in cases {
            assert_eq!(
                check(feed.as_bytes(), text.as_bytes(), &trust, &running()),
                Err(UpdateError::BadSignature),
                "{name}"
            );
        }
        // Bytes that are not UTF-8 at all.
        assert_eq!(
            check(feed.as_bytes(), &[0xff, 0xfe, 0xfd], &trust, &running()),
            Err(UpdateError::BadSignature)
        );
    }

    #[test]
    fn an_unusable_key_verifies_nothing() {
        let signer = TestSigner::generate().unwrap();
        let feed = good().to_string();
        for key in ["", "not base64!", "RWQ", "AAAA"] {
            assert_eq!(
                check_with(&signer, key, feed.as_bytes(), false),
                Err(UpdateError::BadSignature),
                "{key:?}"
            );
        }
    }

    #[test]
    fn a_feed_and_a_signature_over_their_bounds_are_refused_before_anything_is_parsed() {
        let signer = TestSigner::generate().unwrap();
        let url = feed_url();
        let trust = Trust {
            key: signer.public_key(),
            feed: &url,
            loopback_http: false,
        };
        // A feed of exactly the limit passes the bound (and is then a valid, signed, JSON feed
        // padded with an unknown field); one byte more is `Malformed` whatever it says.
        let mut padded = good();
        let base = padded.to_string().len();
        let pad_to = |total: usize| -> Vec<u8> {
            let mut v = padded.clone();
            v["pad"] = json!("x".repeat(total - base - ",\"pad\":\"\"".len()));
            v.to_string().into_bytes()
        };
        let at_limit = pad_to(MAX_FEED_BYTES);
        assert_eq!(at_limit.len(), MAX_FEED_BYTES);
        let sig = signer.sign(&at_limit).unwrap();
        assert!(matches!(
            check(&at_limit, sig.as_bytes(), &trust, &running()),
            Ok(Checked::Offer(_))
        ));
        let over = pad_to(MAX_FEED_BYTES + 1);
        let sig = signer.sign(&over).unwrap();
        assert_eq!(
            check(&over, sig.as_bytes(), &trust, &running()),
            Err(UpdateError::Malformed)
        );
        // Even with a signature that is nonsense: the size comes first, so nothing of it is read.
        assert_eq!(
            check(&over, b"x", &trust, &running()),
            Err(UpdateError::Malformed)
        );
        padded["pad"] = json!("");
        // A signature file over 1 KiB.
        let feed = good().to_string();
        let long_sig = format!(
            "{}\n{}",
            signer.sign(feed.as_bytes()).unwrap(),
            "x".repeat(MAX_SIG_BYTES)
        );
        assert_eq!(
            check(feed.as_bytes(), long_sig.as_bytes(), &trust, &running()),
            Err(UpdateError::Malformed)
        );
        // A real signature is well under the limit.
        assert!(signer.sign(feed.as_bytes()).unwrap().len() < MAX_SIG_BYTES);
    }

    #[test]
    fn notes_are_cut_and_never_markup() {
        // Oversized notes are cut to 2,000 characters, not refused.
        let Ok(Checked::Offer(offer)) = check_json(&with("notes", json!("é".repeat(5_000))))
        else {
            panic!("a long note is still an offer");
        };
        assert_eq!(offer.notes.chars().count(), MAX_NOTES_CHARS);
        // Markup is text: kept as typed, never interpreted here (the view draws it as text), and
        // control characters other than a line break are not kept.
        let Ok(Checked::Offer(offer)) =
            check_json(&with("notes", json!("<b>Hi</b>\u{7}\r\nSecond\tline\u{0}")))
        else {
            panic!("an offer");
        };
        assert_eq!(offer.notes, "<b>Hi</b>\nSecond line");
        // No notes at all is fine.
        let Ok(Checked::Offer(offer)) = check_json(&without("notes")) else {
            panic!("an offer");
        };
        assert_eq!(offer.notes, "");
    }

    #[test]
    fn an_unknown_field_is_ignored() {
        let mut feed = good();
        feed["channel"] = json!("beta");
        feed["delta"] = json!({"from": 5});
        assert!(matches!(check_json(&feed), Ok(Checked::Offer(_))));
    }

    #[test]
    fn the_same_build_is_up_to_date_and_a_newer_macos_is_kept_as_the_reason() {
        assert_eq!(
            check_json(&with("build", json!(1000))),
            Ok(Checked::UpToDate)
        );
        // A build equal to the running one is not an offer even with a changed archive address.
        assert_eq!(
            check_json(&with("min_os", json!("16"))),
            Ok(Checked::NeedsNewerMacOs {
                min_os: "16".to_owned()
            })
        );
        assert_eq!(
            check_json(&with("min_os", json!("15.2.1"))),
            Ok(Checked::NeedsNewerMacOs {
                min_os: "15.2.1".to_owned()
            })
        );
        // The macOS that is running, exactly, is enough.
        assert!(matches!(
            check_json(&with("min_os", json!("15.2"))),
            Ok(Checked::Offer(_))
        ));
        assert!(matches!(
            check_json(&with("min_os", json!("10.15"))),
            Ok(Checked::Offer(_))
        ));
        // An older build is an error even when it also needs a newer macOS.
        let mut old = with("build", json!(5));
        old["min_os"] = json!("99");
        assert_eq!(check_json(&old), Err(UpdateError::Older));
        assert_eq!(Checked::UpToDate.into_offer(), None);
    }

    /// ADR-008: GitHub Releases' URL shapes. The feed is `releases/latest/download/appcast.json` on
    /// `github.com`, the zip `releases/download/<tag>/Emblem-<version>.zip` on the same host: an
    /// offer. A query or a fragment is malformed, and a zip on the CDN's own name (or any other
    /// host) is the wrong host: only the network layer may follow GitHub's redirect there, the
    /// feed never names it. Another repo's path on `github.com` is not refused here (the feed's
    /// signature is what says the release is ours).
    #[test]
    fn github_release_url_shapes() {
        let signer = TestSigner::generate().unwrap();
        let feed = SiteUrl::parse(
            "https://github.com/KJ-AIML/emblem/releases/latest/download/appcast.json",
        )
        .unwrap();
        let trust = Trust {
            key: signer.public_key(),
            feed: &feed,
            loopback_http: false,
        };
        let with_url = |zip: &str| {
            let mut value = good();
            value["url"] = json!(zip);
            let bytes = value.to_string();
            let sig = signer.sign(bytes.as_bytes()).unwrap();
            check(bytes.as_bytes(), sig.as_bytes(), &trust, &running())
        };
        let zip = "https://github.com/KJ-AIML/emblem/releases/download/v0.1.1/Emblem-0.1.1.zip";
        let Ok(Checked::Offer(offer)) = with_url(zip) else {
            panic!("the GitHub shape is not an offer");
        };
        assert_eq!(offer.url.as_str(), zip);
        assert_eq!(
            offer.signature_url().unwrap().as_str(),
            "https://github.com/KJ-AIML/emblem/releases/download/v0.1.1/Emblem-0.1.1.zip.minisig"
        );
        assert!(matches!(
            with_url("https://github.com/someone/else/releases/download/v9/Emblem.zip"),
            Ok(Checked::Offer(_))
        ));
        for (zip, want) in [
            (
                "https://github.com/KJ-AIML/emblem/releases/download/v0.1.1/Emblem-0.1.1.zip?x=1",
                UpdateError::Malformed,
            ),
            (
                "https://github.com/KJ-AIML/emblem/releases/download/v0.1.1/Emblem-0.1.1.zip#x",
                UpdateError::Malformed,
            ),
            (
                "https://release-assets.githubusercontent.com/github-production-release-asset/1/2",
                UpdateError::WrongHost,
            ),
            (
                "https://objects.githubusercontent.com/github-production-release-asset-2e65be/1",
                UpdateError::WrongHost,
            ),
            (
                "https://api.github.com/repos/KJ-AIML/emblem/releases/assets/1",
                UpdateError::WrongHost,
            ),
            (
                "https://github.com.evil.example/KJ-AIML/emblem/Emblem-0.1.1.zip",
                UpdateError::WrongHost,
            ),
            (
                "http://github.com/KJ-AIML/emblem/Emblem-0.1.1.zip",
                UpdateError::WrongHost,
            ),
            (
                "https://github.com:8443/KJ-AIML/emblem/Emblem-0.1.1.zip",
                UpdateError::WrongHost,
            ),
        ] {
            assert_eq!(with_url(zip), Err(want), "{zip}");
        }
    }

    #[test]
    fn loopback_http_is_only_for_a_test_world_and_only_for_loopback() {
        let signer = TestSigner::generate().unwrap();
        let local = SiteUrl::parse("http://127.0.0.1:8123/appcast.json").unwrap();
        let mut feed = good();
        feed["url"] = json!("http://127.0.0.1:8123/Emblem.zip");
        let bytes = feed.to_string();
        let sig = signer.sign(bytes.as_bytes()).unwrap();
        let trust = |loopback_http| Trust {
            key: signer.public_key(),
            feed: &local,
            loopback_http,
        };
        // The seam closed (every real build): plain http to loopback is a wrong host.
        assert_eq!(
            check(bytes.as_bytes(), sig.as_bytes(), &trust(false), &running()),
            Err(UpdateError::WrongHost)
        );
        // Open (a debug build's test world): accepted, on the same port.
        assert!(matches!(
            check(bytes.as_bytes(), sig.as_bytes(), &trust(true), &running()),
            Ok(Checked::Offer(_))
        ));
        // Open, but not loopback: still refused (http to a real host), and another port too.
        let remote = SiteUrl::parse("http://updates.emblem.test/appcast.json").unwrap();
        let mut feed = good();
        feed["url"] = json!("http://updates.emblem.test/Emblem.zip");
        let bytes = feed.to_string();
        let sig = signer.sign(bytes.as_bytes()).unwrap();
        let trust_remote = Trust {
            key: signer.public_key(),
            feed: &remote,
            loopback_http: true,
        };
        assert_eq!(
            check(bytes.as_bytes(), sig.as_bytes(), &trust_remote, &running()),
            Err(UpdateError::WrongHost)
        );
        let mut feed = good();
        feed["url"] = json!("http://127.0.0.1:9999/Emblem.zip");
        let bytes = feed.to_string();
        let sig = signer.sign(bytes.as_bytes()).unwrap();
        assert_eq!(
            check(bytes.as_bytes(), sig.as_bytes(), &trust(true), &running()),
            Err(UpdateError::WrongHost)
        );
    }

    /// A signature made by the real minisign, not by our own signer: the vector in
    /// `minisign-verify`'s own tests and docs (`verify_prehashed`, "test", made by the reference
    /// tool, trusted comment `timestamp:1556193335 file:test`). It proves the verifier here reads
    /// the real format, not only what the test signer writes.
    #[test]
    fn an_independent_real_minisign_signature_verifies() {
        const KEY: &str = "RWQf6LRCGA9i53mlYecO4IzT51TGPpvWucNSCh1CBM0QTaLn73Y7GFO3";
        const SIG: &str = "untrusted comment: signature from minisign secret key\n\
RUQf6LRCGA9i559r3g7V1qNyJDApGip8MfqcadIgT9CuhV3EMhHoN1mGTkUidF/z7SrlQgXdy8ofjb7bNJJylDOocrCo8KLzZwo=\n\
trusted comment: timestamp:1556193335\tfile:test\n\
y/rUw2y8/hOUYjZU71eHp/Wo1KZ40fGy2VJEDl34XMJM+TX48Ss/17u3IvIfbVR1FkZZSNCisQbuQY+bHwhEBg==";
        let offer = Offer {
            version: "1".to_owned(),
            build: 1,
            url: SiteUrl::parse(ARCHIVE_URL).unwrap(),
            // SHA-256 of "test".
            sha256: "9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08".to_owned(),
            min_os: "14".to_owned(),
            notes: String::new(),
            signed: SignedFeed {
                feed: String::new(),
                sig: String::new(),
            },
        };
        assert_eq!(
            verify_archive(&b"test"[..], &offer, KEY, SIG.as_bytes()),
            Ok(4)
        );
        // The same real signature over other bytes does not verify (hash first, then signature).
        let mut other = offer.clone();
        other.sha256 = "0".repeat(64);
        assert_eq!(
            verify_archive(&b"Test"[..], &offer, KEY, SIG.as_bytes()),
            Err(UpdateError::BadHash)
        );
        assert_eq!(
            verify_archive(&b"test"[..], &other, KEY, SIG.as_bytes()),
            Err(UpdateError::BadHash)
        );
        let mut forged = offer;
        forged.sha256 = {
            use std::fmt::Write as _;
            Sha256::digest(b"Test")
                .iter()
                .fold(String::new(), |mut s, b| {
                    let _ = write!(s, "{b:02x}");
                    s
                })
        };
        assert_eq!(
            verify_archive(&b"Test"[..], &forged, KEY, SIG.as_bytes()),
            Err(UpdateError::BadSignature)
        );
        // And the feed check accepts that real signature for the real bytes "test"... as a feed
        // that is not JSON: signature first (valid), then it is not readable.
        let url = feed_url();
        let trust = Trust {
            key: KEY,
            feed: &url,
            loopback_http: false,
        };
        assert_eq!(
            check(b"test", SIG.as_bytes(), &trust, &running()),
            Err(UpdateError::Malformed)
        );
    }

    fn sha_hex(bytes: &[u8]) -> String {
        use std::fmt::Write as _;
        Sha256::digest(bytes)
            .iter()
            .fold(String::new(), |mut s, b| {
                let _ = write!(s, "{b:02x}");
                s
            })
    }

    fn offer_for(archive: &[u8]) -> Offer {
        Offer {
            version: "0.1.1".to_owned(),
            build: 1001,
            url: SiteUrl::parse(ARCHIVE_URL).unwrap(),
            sha256: sha_hex(archive),
            min_os: "14".to_owned(),
            notes: String::new(),
            signed: SignedFeed {
                feed: String::new(),
                sig: String::new(),
            },
        }
    }

    #[test]
    fn the_archive_table_bad_hash_hash_of_another_file_bad_signature() {
        let signer = TestSigner::generate().unwrap();
        let other = TestSigner::generate().unwrap();
        let archive = b"PK the real archive".repeat(1_000);
        let sig = signer.sign(&archive).unwrap();
        let good_offer = offer_for(&archive);
        // The good one.
        assert_eq!(
            verify_archive(
                &archive[..],
                &good_offer,
                signer.public_key(),
                sig.as_bytes()
            ),
            Ok(u64::try_from(archive.len()).unwrap())
        );
        // Bad hash: the feed's hash is not the archive's.
        let mut bad_hash = good_offer.clone();
        bad_hash.sha256 = "0".repeat(64);
        assert_eq!(
            verify_archive(&archive[..], &bad_hash, signer.public_key(), sig.as_bytes()),
            Err(UpdateError::BadHash)
        );
        // The hash of another file.
        let mut other_file = good_offer.clone();
        other_file.sha256 = sha_hex(b"another file");
        assert_eq!(
            verify_archive(
                &archive[..],
                &other_file,
                signer.public_key(),
                sig.as_bytes()
            ),
            Err(UpdateError::BadHash)
        );
        // One byte flipped in the archive (hash and signature both fail: the hash is reported).
        let mut flipped = archive.clone();
        if let Some(b) = flipped.get_mut(500) {
            *b ^= 1;
        }
        assert_eq!(
            verify_archive(
                &flipped[..],
                &good_offer,
                signer.public_key(),
                sig.as_bytes()
            ),
            Err(UpdateError::BadHash)
        );
        // A tampered archive whose hash the (compromised) feed names but nobody signed: refused by
        // the archive's own signature.
        let tampered_offer = offer_for(&flipped);
        assert_eq!(
            verify_archive(
                &flipped[..],
                &tampered_offer,
                signer.public_key(),
                sig.as_bytes()
            ),
            Err(UpdateError::BadSignature)
        );
        // Another key signed the right bytes.
        let alien = other.sign(&archive).unwrap();
        assert_eq!(
            verify_archive(
                &archive[..],
                &good_offer,
                signer.public_key(),
                alien.as_bytes()
            ),
            Err(UpdateError::BadSignature)
        );
        // A truncated signature, an empty one, and an oversized one.
        for text in [
            sig[..sig.len() / 2].to_owned(),
            String::new(),
            format!("{sig}{}", "x".repeat(MAX_SIG_BYTES)),
        ] {
            let want = if text.len() > MAX_SIG_BYTES {
                UpdateError::Malformed
            } else {
                UpdateError::BadSignature
            };
            assert_eq!(
                verify_archive(
                    &archive[..],
                    &good_offer,
                    signer.public_key(),
                    text.as_bytes()
                ),
                Err(want),
                "{}",
                text.len()
            );
        }
    }

    #[test]
    fn a_legacy_signature_is_refused_for_an_archive() {
        // The streaming verifier cannot do the legacy (not prehashed) mode, and the feed check
        // refuses it too: one mode only. This is the minisign-verify test vector `verify`, a
        // legacy-mode signature of "test" by the same key.
        const KEY: &str = "RWQf6LRCGA9i53mlYecO4IzT51TGPpvWucNSCh1CBM0QTaLn73Y7GFO3";
        const LEGACY: &str = "untrusted comment: signature from minisign secret key\n\
RWQf6LRCGA9i59SLOFxz6NxvASXDJeRtuZykwQepbDEGt87ig1BNpWaVWuNrm73YiIiJbq71Wi+dP9eKL8OC351vwIasSSbXxwA=\n\
trusted comment: timestamp:1555779966\tfile:test\n\
QtKMXWyYcwdpZAlPF7tE2ENJkRd1ujvKjlj1m9RtHTBnZPa5WKU5uWRs5GoP5M/VqE81QFuMKI5k/SfNQUaOAA==";
        let offer = offer_for(b"test");
        assert_eq!(
            verify_archive(&b"test"[..], &offer, KEY, LEGACY.as_bytes()),
            Err(UpdateError::BadSignature)
        );
        let url = feed_url();
        let trust = Trust {
            key: KEY,
            feed: &url,
            loopback_http: false,
        };
        assert_eq!(
            check(b"test", LEGACY.as_bytes(), &trust, &running()),
            Err(UpdateError::BadSignature)
        );
    }

    #[test]
    fn an_archive_over_its_cap_is_too_large_and_is_not_read_to_the_end() {
        let signer = TestSigner::generate().unwrap();
        let sig = signer.sign(b"x").unwrap();
        let offer = offer_for(b"x");
        // An endless reader: the verifier stops at the cap instead of reading for ever.
        let endless = std::io::repeat(7).take(u64::MAX);
        assert_eq!(
            verify_archive(endless, &offer, signer.public_key(), sig.as_bytes()),
            Err(UpdateError::TooLarge)
        );
    }

    /// Hostile signature, key and feed bytes: every prefix of a real signature, every byte of it
    /// flipped three ways, and a few thousand random strings. Nothing panics (a panic would unwind
    /// into the engine), and nothing but the genuine pair verifies.
    #[test]
    fn hostile_bytes_never_panic_and_never_verify() {
        let signer = TestSigner::generate().unwrap();
        let url = feed_url();
        let feed = good().to_string();
        let sig = signer.sign(feed.as_bytes()).unwrap().into_bytes();
        let trust = Trust {
            key: signer.public_key(),
            feed: &url,
            loopback_http: false,
        };
        assert!(matches!(
            check(feed.as_bytes(), &sig, &trust, &running()),
            Ok(Checked::Offer(_))
        ));
        // The first line of a signature file is the untrusted comment: by its name it is not
        // signed, so changing it changes nothing. Past it, every byte matters (but two characters
        // of the base64 have spare bits at their end, which a decoder may ignore).
        let signed_from = sig.iter().position(|b| *b == b'\n').map_or(0, |n| n + 1);
        let mut verified_in_signed_part = 0_u32;
        let mut try_sig = |bytes: &[u8], touched: usize| {
            if check(feed.as_bytes(), bytes, &trust, &running()).is_ok() && touched >= signed_from {
                verified_in_signed_part += 1;
            }
        };
        for cut in 0..sig.len() {
            try_sig(sig.get(..cut).unwrap_or_default(), usize::MAX);
        }
        for at in 0..sig.len() {
            for flip in [0x00_u8, 0xff, 0x20] {
                let mut mutated = sig.clone();
                if let Some(b) = mutated.get_mut(at) {
                    *b = if flip == 0x20 { *b ^ 0x20 } else { flip };
                }
                try_sig(&mutated, at);
            }
        }
        // A xorshift stream: random bytes, random lengths up to the bound.
        let mut x = 0x9e37_79b9_7f4a_7c15_u64;
        let mut next = move || {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x
        };
        for _ in 0..4_000 {
            let len = usize::try_from(next() % 1_100).unwrap_or(0);
            let random: Vec<u8> = (0..len)
                .map(|_| u8::try_from(next() & 0xff).unwrap_or(0))
                .collect();
            try_sig(&random, usize::MAX);
            // Random keys, and random bytes as a feed.
            let key = String::from_utf8_lossy(&random).into_owned();
            let other = Trust {
                key: &key,
                feed: &url,
                loopback_http: false,
            };
            assert!(check(feed.as_bytes(), &sig, &other, &running()).is_err());
            assert!(check(&random, &sig, &trust, &running()).is_err());
            let offer = offer_for(&random);
            assert!(verify_archive(&random[..], &offer, signer.public_key(), &sig).is_err());
        }
        assert!(
            verified_in_signed_part <= 6,
            "{verified_in_signed_part} altered signatures verified"
        );
    }

    #[test]
    fn os_versions_parse_and_compare() {
        for (text, want) in [
            ("14", Some((14, 0, 0))),
            ("14.0", Some((14, 0, 0))),
            ("27.2.1", Some((27, 2, 1))),
            ("10.0.19045", Some((10, 0, 19_045))),
            ("10.0.26100", Some((10, 0, 26_100))),
            ("", None),
            (".", None),
            ("14.", None),
            (".14", None),
            ("14.0.1.2", None),
            ("-1", None),
            ("1e3", None),
            ("14a", None),
            ("1234567", None),
        ] {
            assert_eq!(
                OsVersion::parse(text).map(|v| (v.major, v.minor, v.patch)),
                want,
                "{text:?}"
            );
        }
        let a = OsVersion::parse("14.9").unwrap();
        let b = OsVersion::parse("15").unwrap();
        assert!(a < b);
        assert_eq!(b.to_string(), "15.0");
        assert_eq!(OsVersion::parse("27.2.1").unwrap().to_string(), "27.2.1");
    }

    #[test]
    fn a_bundle_version_is_a_build() {
        for (text, want) in [
            ("1", Some(1)),
            ("42", Some(42)),
            ("4294967295", Some(u32::MAX)),
            ("4294967296", None),
            ("0", None),
            ("0.0.0", None),
            ("0.1.0", Some(1_000)),
            ("0.1.1", Some(1_001)),
            ("0.2.0", Some(2_000)),
            ("1.0.0", Some(1_000_000)),
            ("1.2", Some(1_002_000)),
            ("12.34.56", Some(12_034_056)),
            ("0.1.1000", None),
            ("1.2.3.4", None),
            ("", None),
            ("1.x", None),
            ("-1", None),
            ("1..2", None),
        ] {
            assert_eq!(build_of(text), want, "{text:?}");
        }
    }

    #[test]
    fn windows_feed_min_os_compares_five_digit_builds() {
        let signer = TestSigner::generate().unwrap();
        let feed_url = SiteUrl::parse(
            "https://github.com/KJ-AIML/emblem/releases/latest/download/appcast-win.json",
        )
        .unwrap();
        let feed_json = format!(
            r#"{{
              "version": "0.1.5",
              "build": 1005,
              "url": "https://github.com/KJ-AIML/emblem/releases/download/v0.1.5/Emblem-0.1.5-win-x64.zip",
              "sha256": "{}",
              "min_os": "10.0.19045",
              "notes": "Windows updater."
            }}"#,
            "a".repeat(64)
        );
        let sig = signer.sign(feed_json.as_bytes()).unwrap();
        let trust = Trust {
            key: signer.public_key(),
            feed: &feed_url,
            loopback_http: false,
        };
        let win11 = Running {
            version: "0.1.4".to_owned(),
            build: 1_004,
            os: OsVersion {
                major: 10,
                minor: 0,
                patch: 26_100,
            },
        };
        let got_offer = check(feed_json.as_bytes(), sig.as_bytes(), &trust, &win11).unwrap();
        assert!(
            matches!(got_offer, Checked::Offer(o) if o.build == 1_005 && o.min_os == "10.0.19045")
        );

        let old_win10 = Running {
            version: "0.1.4".to_owned(),
            build: 1_004,
            os: OsVersion {
                major: 10,
                minor: 0,
                patch: 17_763,
            },
        };
        let got_old = check(feed_json.as_bytes(), sig.as_bytes(), &trust, &old_win10).unwrap();
        assert_eq!(
            got_old,
            Checked::NeedsNewerMacOs {
                min_os: "10.0.19045".to_owned()
            }
        );
    }
}
