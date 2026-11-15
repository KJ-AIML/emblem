//! Site icons (F1): which icon a page gets, under which key it is kept, and which bytes are good
//! enough to keep.
//!
//! - `IconKey` names a site as `scheme://host:port`, the port always written out (the default
//!   one too), so `http://a.test` and `http://a.test:8080` are two sites (Search #413 kept them
//!   under one key).
//! - `IconLink` is one `<link rel="…icon…">` a page declared, as the isolated-world collector
//!   reports it, with the page it read them from (`report_from_json`).
//! - `pick` chooses the link to fetch: a PNG or an apple-touch-icon of 32 px or more first, then
//!   any other declared icon that is not SVG, then `/favicon.ico` (`with_fallback` adds the
//!   page's own one to the list, so it counts as declared by the page's origin, R2).
//! - `accept` keeps only a PNG or an ICO of at most 64 KiB whose decoded sides are at most
//!   256 px; an ICO is turned into a PNG. `Png` can only hold bytes that passed a PNG check.
//!
//! Pure: decoding is the `image` crate's (PNG and ICO only), from memory.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::fmt;
use std::io::Cursor;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use emblem_primitives::SiteUrl;
use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// The most bytes an icon may have, fetched or stored: 64 KiB.
pub const MAX_ICON_BYTES: usize = 64 * 1024;
/// The longest side, in pixels, of an icon that is kept.
pub const MAX_ICON_SIDE: u32 = 256;
/// The most sites whose icon is kept, in memory and in the store; the least recent go first, when
/// an icon is stored (`BrowserState::apply`) and when the store is loaded (`Store::load_icons`).
pub const ICON_CAP: usize = 2_000;
/// The most bytes all the kept icons have together: 8 MiB.
pub const ICON_BYTES_BUDGET: usize = 8 * 1024 * 1024;
/// The most links a page's report is read for.
pub const MAX_LINKS: usize = 16;
/// The longest `href` read from a page's report, in bytes.
const MAX_HREF: usize = 2_048;
/// The longest `rel`, `sizes` or `type` read from a page's report, in bytes.
const MAX_ATTR: usize = 64;
/// The smallest side a preferred icon has: the tab row draws a tile of 18 points, 36 pixels on
/// a Retina screen.
const PREFERRED_SIDE: u32 = 32;
/// The side an apple-touch-icon is taken to have when it does not say (Apple's own size).
const APPLE_TOUCH_SIDE: u32 = 180;
/// An ICO is scaled down to this side, at most, before it becomes a PNG: the result then always
/// fits in `MAX_ICON_BYTES`.
const ICO_TO_PNG_SIDE: u32 = 64;
/// The path of the icon every site may have without declaring it.
const FALLBACK_PATH: &str = "/favicon.ico";
/// The `rel` of the fallback link `with_fallback` adds.
pub const FALLBACK_REL: &str = "emblem-fallback";

const PNG_SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n'];
const ICO_SIGNATURE: [u8; 4] = [0, 0, 1, 0];

// ---- IconKey ------------------------------------------------------------------------------------

/// The site an icon belongs to: `scheme://host:port`, with the default port written out
/// (`https://example.com:443`). Only `http` and `https` pages with a host have one.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct IconKey(String);

impl IconKey {
    /// The key of the site `url` is on; `None` for a page that is not `http` or `https`.
    pub fn of(url: &SiteUrl) -> Option<IconKey> {
        let scheme = url.scheme();
        if scheme != "http" && scheme != "https" {
            return None;
        }
        let host = url.host_str().filter(|h| !h.is_empty())?;
        let port = url.port_or_known_default()?;
        Some(IconKey(format!("{scheme}://{host}:{port}")))
    }

    /// Reads a key back: only the exact text `of` makes is one.
    pub fn parse(text: &str) -> Option<IconKey> {
        let url = SiteUrl::parse(text).ok()?;
        IconKey::of(&url).filter(|key| key.0 == text)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for IconKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("IconKey").field(&self.0).finish()
    }
}

impl Serialize for IconKey {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for IconKey {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        IconKey::parse(&text)
            .ok_or_else(|| D::Error::custom("not an icon key (scheme://host:port)"))
    }
}

impl JsonSchema for IconKey {
    fn schema_name() -> Cow<'static, str> {
        Cow::Borrowed("IconKey")
    }

    fn json_schema(_generator: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "type": "string",
            "description": "A site: scheme://host:port, the port always written out.",
        })
    }
}

// ---- Png ----------------------------------------------------------------------------------------

/// The bytes of a PNG of at most `MAX_ICON_BYTES` whose header says its sides are 1 to
/// `MAX_ICON_SIDE` pixels. On the wire (an event, the store) it is base64 text, checked again
/// when read. `accept` makes one from what a server sent; `from_png` checks the header only.
#[derive(Clone, PartialEq, Eq)]
pub struct Png(Vec<u8>);

impl Png {
    /// `bytes` if they are a PNG within the limits by their header (signature, `IHDR`, sides,
    /// size). The pixels are not decoded: `accept` does that for what comes from the network.
    pub fn from_png(bytes: Vec<u8>) -> Option<Png> {
        let (w, h) = png_header_size(&bytes)?;
        let side = 1..=MAX_ICON_SIDE;
        (bytes.len() <= MAX_ICON_BYTES && side.contains(&w) && side.contains(&h))
            .then_some(Png(bytes))
    }

    pub fn bytes(&self) -> &[u8] {
        &self.0
    }

    pub fn into_bytes(self) -> Vec<u8> {
        self.0
    }
}

impl fmt::Debug for Png {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Png({} bytes)", self.0.len())
    }
}

impl Serialize for Png {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&BASE64.encode(&self.0))
    }
}

impl<'de> Deserialize<'de> for Png {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = Cow::<str>::deserialize(deserializer)?;
        // Base64 is 4 characters for 3 bytes: anything longer cannot be within the limit, and is
        // refused before it is decoded.
        if text.len() > MAX_ICON_BYTES.div_ceil(3).saturating_mul(4) {
            return Err(D::Error::custom("icon too large"));
        }
        let bytes = BASE64
            .decode(text.as_bytes())
            .map_err(|_| D::Error::custom("icon is not base64"))?;
        Png::from_png(bytes).ok_or_else(|| D::Error::custom("icon is not a PNG within the limits"))
    }
}

impl JsonSchema for Png {
    fn schema_name() -> Cow<'static, str> {
        Cow::Borrowed("Png")
    }

    fn json_schema(_generator: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "type": "string",
            "contentEncoding": "base64",
            "contentMediaType": "image/png",
            "description": "A PNG of at most 64 KiB and 256 x 256 pixels, in base64.",
        })
    }
}

/// The width and height a PNG's `IHDR` chunk says, if `bytes` start like a PNG.
fn png_header_size(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.get(..8)? != PNG_SIGNATURE || bytes.get(12..16)? != b"IHDR" {
        return None;
    }
    let be = |at: usize| -> Option<u32> {
        let b: [u8; 4] = bytes.get(at..at + 4)?.try_into().ok()?;
        Some(u32::from_be_bytes(b))
    };
    Some((be(16)?, be(20)?))
}

/// The icon to keep from what a server sent: a PNG or an ICO of at most `MAX_ICON_BYTES` that
/// decodes, with sides of at most `MAX_ICON_SIDE`. A PNG is kept as it came; an ICO is scaled
/// down to 64 px at most and written as a PNG. Anything else (SVG, GIF, HTML, a broken file) is
/// `None`.
pub fn accept(bytes: &[u8]) -> Option<Png> {
    if bytes.len() > MAX_ICON_BYTES {
        return None;
    }
    if bytes.starts_with(&PNG_SIGNATURE) {
        decode(bytes, image::ImageFormat::Png)?;
        return Png::from_png(bytes.to_vec());
    }
    if bytes.starts_with(&ICO_SIGNATURE) {
        let mut image = decode(bytes, image::ImageFormat::Ico)?;
        if image.width() > ICO_TO_PNG_SIDE || image.height() > ICO_TO_PNG_SIDE {
            image = image.resize(
                ICO_TO_PNG_SIDE,
                ICO_TO_PNG_SIDE,
                image::imageops::FilterType::Triangle,
            );
        }
        let mut out = Cursor::new(Vec::new());
        image.write_to(&mut out, image::ImageFormat::Png).ok()?;
        return Png::from_png(out.into_inner());
    }
    None
}

/// `bytes` decoded as `format`, refused past `MAX_ICON_SIDE` on a side (the decoder checks the
/// header before it allocates).
fn decode(bytes: &[u8], format: image::ImageFormat) -> Option<image::DynamicImage> {
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_ICON_SIDE);
    limits.max_image_height = Some(MAX_ICON_SIDE);
    limits.max_alloc = Some(16 * 1024 * 1024);
    let mut reader = image::ImageReader::with_format(Cursor::new(bytes), format);
    reader.limits(limits);
    let image = reader.decode().ok()?;
    (image.width() <= MAX_ICON_SIDE && image.height() <= MAX_ICON_SIDE).then_some(image)
}

// ---- limits -------------------------------------------------------------------------------------

/// How many of the icons, taken in the order given (the most wanted first), the two limits allow:
/// the longest run from the start that is at most `ICON_CAP` icons and `ICON_BYTES_BUDGET` bytes
/// (`sizes` are the icons' byte lengths). One rule for the three places that bound the icons: a
/// run's `IconStored`, and the store's load (`Store::load_icons`).
///
/// The budget is 8 MiB because a typical favicon is 1 to 5 KiB (so the count cap of 2,000 is what
/// bounds a normal profile, at about 8 MiB when every icon is 4 KiB), an apple-touch-icon of
/// 180 px is 5 to 30 KiB (the budget holds some 400 of those), and a hostile page can make each
/// 64 KiB (`MAX_ICON_BYTES`; the budget then holds 128). That is a seventh of the 60 MB footprint
/// at the worst, where the count cap alone allowed 128 MiB.
pub fn keep_count(sizes: impl IntoIterator<Item = usize>) -> usize {
    let mut bytes = 0_usize;
    let mut kept = 0_usize;
    for size in sizes {
        bytes = bytes.saturating_add(size);
        if kept == ICON_CAP || bytes > ICON_BYTES_BUDGET {
            break;
        }
        kept += 1;
    }
    kept
}

// One icon always fits the budget, so the newest icon is never the one `keep_count` drops.
const _: () = assert!(MAX_ICON_BYTES < ICON_BYTES_BUDGET);

/// Which icon was stored or used last: a counter that goes up each time a site's icon is stored
/// or its site is visited, and the number each site was given then. The icon with the lowest
/// number is the first to go when a limit is passed. The icons the store gave at start are numbered
/// in the order it ranked them (`IconRecency::seeded`); a site with no number (one nobody ranked)
/// counts as the oldest. Runtime only.
#[derive(Debug, Clone, Default)]
pub struct IconRecency {
    last: u64,
    of: BTreeMap<IconKey, u64>,
}

impl IconRecency {
    /// The recency of icons the store ranked at start: `oldest_first` in the order they are given,
    /// so the last one is the most recent (`Store::load_icons_ranked`, reversed). Without it every
    /// loaded icon has no number and the first evictions would drop the smallest keys.
    pub fn seeded(oldest_first: &[IconKey]) -> IconRecency {
        let mut recency = IconRecency::default();
        for key in oldest_first {
            recency.touch(key);
        }
        recency
    }

    /// `key` was stored or used now: it is the most recent.
    pub fn touch(&mut self, key: &IconKey) {
        self.last = self.last.wrapping_add(1);
        self.of.insert(key.clone(), self.last);
    }

    /// The number `key` was given the last time; 0 when it has none.
    pub fn of(&self, key: &IconKey) -> u64 {
        self.of.get(key).copied().unwrap_or(0)
    }

    /// Forgets the sites `keep` says no to (their icon is gone).
    pub fn retain(&mut self, mut keep: impl FnMut(&IconKey) -> bool) {
        self.of.retain(|key, _| keep(key));
    }
}

// ---- links ------------------------------------------------------------------------------------

/// One icon a page declared (`<link rel="icon" href=… sizes=… type=…>`), as the isolated-world
/// collector read it: `href` resolved against the page, `rel` in lower case.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct IconLink {
    pub href: SiteUrl,
    pub rel: String,
    /// The `sizes` attribute as written (`32x32`, `16x16 32x32`, `any`), or empty.
    #[serde(default)]
    pub sizes: String,
    /// The `type` attribute (`image/png`), lower case, or empty.
    #[serde(default, rename = "type")]
    pub mime: String,
}

impl IconLink {
    /// A link with only an `href` and a `rel`.
    pub fn new(href: SiteUrl, rel: &str) -> IconLink {
        IconLink {
            href,
            rel: rel.to_owned(),
            sizes: String::new(),
            mime: String::new(),
        }
    }
}

/// The collector's report: the JSON text of `{page, links}`, where `page` is the URL of the
/// document the links were read from (`document.URL`) and `links` an array of
/// `{href, rel, sizes, type}` objects. `None` when the text is not such an object or `page` is not
/// an `http` or `https` URL: a report must say which page it is about, so a late one cannot be
/// taken for the page the tab is on now.
pub fn report_from_json(text: &str) -> Option<(SiteUrl, Vec<IconLink>)> {
    let report: serde_json::Value = serde_json::from_str(text).ok()?;
    let page = report
        .get("page")?
        .as_str()
        .filter(|p| p.len() <= MAX_HREF)
        .and_then(|p| SiteUrl::parse(p).ok())
        .filter(|p| IconKey::of(p).is_some())?;
    Some((page, links_from_value(report.get("links")?)))
}

/// The links of a report: what is not a link of an icon on `http` or `https` (another scheme,
/// credentials, too long) is left out, and only the first `MAX_LINKS` are read. A value that is
/// not an array gives no links.
fn links_from_value(links: &serde_json::Value) -> Vec<IconLink> {
    let Some(items) = links.as_array() else {
        return Vec::new();
    };
    let field = |item: &serde_json::Value, name: &str, max: usize| -> Option<String> {
        let value = item
            .get(name)
            .and_then(serde_json::Value::as_str)
            .unwrap_or("");
        (value.len() <= max).then(|| value.trim().to_ascii_lowercase())
    };
    items
        .iter()
        .filter_map(|item| {
            let href = item.get("href")?.as_str().filter(|h| h.len() <= MAX_HREF)?;
            let href = SiteUrl::parse(href).ok().filter(fetchable)?;
            Some(IconLink {
                href,
                rel: field(item, "rel", MAX_ATTR)?,
                sizes: field(item, "sizes", MAX_ATTR)?,
                mime: field(item, "type", MAX_ATTR)?,
            })
        })
        .take(MAX_LINKS)
        .collect()
}

/// An `http` or `https` URL without credentials: the only kind of icon URL that is fetched.
fn fetchable(url: &SiteUrl) -> bool {
    matches!(url.scheme(), "http" | "https") && !url.has_credentials() && url.host_str().is_some()
}

/// `links` and then the page's own `/favicon.ico` (on the origin of `page`), which every site
/// may serve without declaring it. Only the first `MAX_LINKS` of `links` are kept; nothing is
/// added for a page that is not `http` or `https`, or when the page declared that URL itself.
///
/// For a page on `https` only `https` links are kept: the net layer refuses a plain-http icon for
/// an https page (mixed content, `Purpose::Favicon`), and `pick` must choose among the links that
/// can be fetched, or the best-ranked one is refused and the page gets no icon at all although its
/// own `/favicon.ico` is there. The rest of that rule (a loopback, private or link-local literal
/// host for a page that is not on one) is not mirrored here: it needs IP parsing, which this layer
/// does not do (`std::net` is not allowed in L0 to L2), so such a link can still be picked and
/// refused; it is a page that declares an icon on a LAN address, which is rare.
pub fn with_fallback(page: &SiteUrl, mut links: Vec<IconLink>) -> Vec<IconLink> {
    let secure = page.scheme() == "https";
    links.retain(|l| fetchable(&l.href) && (!secure || l.href.scheme() == "https"));
    links.truncate(MAX_LINKS);
    if let Some(fallback) = page
        .join(FALLBACK_PATH)
        .filter(|_| IconKey::of(page).is_some())
        && !links.iter().any(|l| l.href == fallback)
    {
        links.push(IconLink::new(fallback, FALLBACK_REL));
    }
    links
}

/// The icon to fetch from `links`, in this order:
/// 1. a PNG (by its `type` or its `.png` path) or an apple-touch-icon whose size is 32 to 256 px
///    (an apple-touch-icon with no `sizes` counts as 180), the smallest such, the first on a tie;
/// 2. any other icon of at most 256 px (or of no stated size) that is not SVG, the first;
/// 3. a `/favicon.ico` link (the fallback `with_fallback` adds).
///
/// SVG (`type`, `.svg` path or `sizes="any"`) is never picked: `accept` refuses it. A link that
/// is not `http`/`https` is not picked either.
pub fn pick(links: &[IconLink]) -> Option<SiteUrl> {
    let mut best: Option<(u8, u32, &IconLink)> = None;
    for link in links.iter().filter(|l| fetchable(&l.href)) {
        let Some(rank) = rank(link) else { continue };
        if best
            .as_ref()
            .is_none_or(|(tier, side, _)| rank < (*tier, *side))
        {
            best = Some((rank.0, rank.1, link));
        }
    }
    best.map(|(_, _, link)| link.href.clone())
}

/// `(tier, side)` of a link for `pick` (lower is better); `None` for a link never picked.
fn rank(link: &IconLink) -> Option<(u8, u32)> {
    let path = url_path(&link.href);
    let svg = link.mime.contains("svg") || path.ends_with(".svg") || link.sizes.contains("any");
    if svg {
        return None;
    }
    if path == FALLBACK_PATH {
        return Some((2, 0));
    }
    let apple = link.rel.contains("apple-touch-icon");
    let png = link.mime == "image/png" || path.ends_with(".png");
    let side = declared_side(&link.sizes).or(apple.then_some(APPLE_TOUCH_SIDE));
    match side {
        Some(s) if s > MAX_ICON_SIDE => None,
        Some(s) if (png || apple) && s >= PREFERRED_SIDE => Some((0, s)),
        _ => Some((1, 0)),
    }
}

/// The path of `url`, lower case, without its query or fragment.
fn url_path(url: &SiteUrl) -> String {
    let text = url.as_str();
    let after_scheme = text.split_once("://").map_or(text, |(_, rest)| rest);
    let path = after_scheme.find('/').map_or("", |at| &after_scheme[at..]);
    let end = path.find(['?', '#']).unwrap_or(path.len());
    path[..end].to_ascii_lowercase()
}

/// The largest side `sizes` names (`16x16 32x32` is 32; a size is its shorter side), if any.
fn declared_side(sizes: &str) -> Option<u32> {
    sizes
        .split_ascii_whitespace()
        .filter_map(|token| {
            let (w, h) = token.split_once(['x', 'X'])?;
            Some(w.parse::<u32>().ok()?.min(h.parse::<u32>().ok()?))
        })
        .max()
}

/// A 16 x 16 PNG, for the tests of this crate.
#[cfg(test)]
pub(crate) fn test_png() -> Png {
    let img = image::DynamicImage::new_rgba8(16, 16);
    let mut out = Cursor::new(Vec::new());
    img.write_to(&mut out, image::ImageFormat::Png).unwrap();
    Png::from_png(out.into_inner()).unwrap()
}

/// A `Png` of exactly `len` bytes (at least `test_png`'s, at most `MAX_ICON_BYTES`): the header
/// is a real one, the rest is padding after the image, which `Png::from_png` does not look at.
#[cfg(test)]
pub(crate) fn test_png_of_len(len: usize) -> Png {
    let mut bytes = test_png().bytes().to_vec();
    assert!(len >= bytes.len());
    bytes.resize(len, 0);
    Png::from_png(bytes).unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(s: &str) -> SiteUrl {
        SiteUrl::parse(s).unwrap()
    }

    #[test]
    fn keep_count_stops_at_the_count_cap_or_the_byte_budget_whichever_comes_first() {
        // Small icons: the count cap.
        assert_eq!(
            keep_count(std::iter::repeat_n(100, ICON_CAP + 50)),
            ICON_CAP
        );
        assert_eq!(keep_count(std::iter::repeat_n(100, 7)), 7);
        assert_eq!(keep_count([]), 0);
        // Large icons: the budget. 128 of 64 KiB fill 8 MiB exactly; the 129th does not fit.
        assert_eq!(
            keep_count(std::iter::repeat_n(MAX_ICON_BYTES, 500)),
            ICON_BYTES_BUDGET / MAX_ICON_BYTES
        );
        // A run, not a pick: a small icon after the one that does not fit is not kept.
        assert_eq!(keep_count([ICON_BYTES_BUDGET, 1]), 1);
        assert_eq!(keep_count([ICON_BYTES_BUDGET - 10, 11, 1]), 1);
        assert_eq!(keep_count([ICON_BYTES_BUDGET - 10, 10, 1]), 2);
        // Sizes that would overflow a sum do not wrap into the budget.
        assert_eq!(keep_count([usize::MAX, usize::MAX]), 0);
    }

    fn link(href: &str, rel: &str, sizes: &str, mime: &str) -> IconLink {
        IconLink {
            href: url(href),
            rel: rel.to_owned(),
            sizes: sizes.to_owned(),
            mime: mime.to_owned(),
        }
    }

    /// A PNG of `w` x `h`, encoded by the `image` crate.
    fn png(w: u32, h: u32) -> Vec<u8> {
        let img = image::DynamicImage::new_rgba8(w, h);
        let mut out = Cursor::new(Vec::new());
        img.write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    }

    /// An ICO with one entry of `side` x `side`, encoded by the `image` crate.
    fn ico(side: u32) -> Vec<u8> {
        let img = image::DynamicImage::new_rgba8(side, side);
        let mut out = Cursor::new(Vec::new());
        img.write_to(&mut out, image::ImageFormat::Ico).unwrap();
        out.into_inner()
    }

    #[test]
    fn icon_key_includes_port() {
        let key = |s: &str| IconKey::of(&url(s)).map(|k| k.as_str().to_owned());
        assert_eq!(
            key("https://example.com/a?b"),
            Some("https://example.com:443".into())
        );
        assert_eq!(
            key("http://example.com/"),
            Some("http://example.com:80".into())
        );
        assert_eq!(
            key("http://example.com:8080/x"),
            Some("http://example.com:8080".into())
        );
        assert_eq!(
            key("https://u:p@Example.COM:443/"),
            Some("https://example.com:443".into())
        );
        assert_eq!(
            key("http://127.0.0.1:5000/"),
            Some("http://127.0.0.1:5000".into())
        );
        // Two ports, two sites (Search #413).
        assert_ne!(key("http://a.test/"), key("http://a.test:8080/"));
        // No icon for a page that is not on the web.
        for none in ["about:blank", "file:///tmp/x.html", "emblem://history"] {
            assert_eq!(key(none), None, "{none}");
        }
        // A key reads back only in the form `of` writes.
        assert!(IconKey::parse("https://example.com:443").is_some());
        for bad in [
            "https://example.com",
            "https://example.com:443/",
            "about:blank",
            "x",
        ] {
            assert_eq!(IconKey::parse(bad), None, "{bad}");
        }
        let k = IconKey::of(&url("http://a.test:81/")).unwrap();
        let json = serde_json::to_string(&k).unwrap();
        assert_eq!(json, r#""http://a.test:81""#);
        assert_eq!(serde_json::from_str::<IconKey>(&json).unwrap(), k);
        assert!(serde_json::from_str::<IconKey>(r#""http://a.test""#).is_err());
    }

    #[test]
    fn oversized_or_svg_icon_rejected() {
        // Good: a 32 x 32 PNG is kept as it came, an ICO becomes a PNG.
        let small = png(32, 32);
        assert_eq!(accept(&small).map(Png::into_bytes), Some(small));
        let from_ico = accept(&ico(48)).unwrap();
        assert!(from_ico.bytes().starts_with(&PNG_SIGNATURE));
        assert_eq!(png_header_size(from_ico.bytes()), Some((48, 48)));
        // An ICO bigger than 64 px is scaled down.
        let big_ico = accept(&ico(128)).unwrap();
        assert_eq!(png_header_size(big_ico.bytes()), Some((64, 64)));
        // Too many pixels on a side.
        assert_eq!(accept(&png(257, 16)), None);
        assert_eq!(accept(&png(16, 300)), None);
        // Too many bytes: a valid PNG padded past 64 KiB.
        let mut padded = png(16, 16);
        padded.resize(MAX_ICON_BYTES + 1, 0);
        assert_eq!(accept(&padded), None);
        // SVG, GIF, HTML, nothing, a broken PNG.
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16"/>"#;
        assert_eq!(accept(svg), None);
        assert_eq!(accept(b"GIF89a\x01\x00\x01\x00"), None);
        assert_eq!(accept(b"<!doctype html><title>404</title>"), None);
        assert_eq!(accept(b""), None);
        let mut broken = png(16, 16);
        broken.truncate(40);
        assert_eq!(accept(&broken), None);
    }

    #[test]
    fn png_reads_back_only_within_the_limits() {
        let p = accept(&png(16, 16)).unwrap();
        let json = serde_json::to_string(&p).unwrap();
        assert!(json.starts_with("\"iVBOR"), "{json}");
        assert_eq!(serde_json::from_str::<Png>(&json).unwrap(), p);
        assert_eq!(format!("{p:?}"), format!("Png({} bytes)", p.bytes().len()));
        // Not base64, not a PNG, too big by its header.
        assert!(serde_json::from_str::<Png>(r#""%%%""#).is_err());
        let gif = serde_json::to_string(&BASE64.encode(b"GIF89a")).unwrap();
        assert!(serde_json::from_str::<Png>(&gif).is_err());
        let huge = serde_json::to_string(&BASE64.encode(png(300, 300))).unwrap();
        assert!(serde_json::from_str::<Png>(&huge).is_err());
        let long = format!("\"{}\"", "A".repeat(MAX_ICON_BYTES * 2));
        assert!(serde_json::from_str::<Png>(&long).is_err());
    }

    #[test]
    fn pick_prefers_a_png_or_touch_icon_of_32_px_or_more() {
        let links = vec![
            link("https://a.test/16.png", "icon", "16x16", "image/png"),
            link("https://a.test/fav.ico", "shortcut icon", "", ""),
            link("https://a.test/apple.png", "apple-touch-icon", "", ""),
            link("https://a.test/48.png", "icon", "48x48", "image/png"),
            link("https://a.test/logo.svg", "icon", "any", "image/svg+xml"),
        ];
        assert_eq!(pick(&links), Some(url("https://a.test/48.png")));
        // Without the 48, the apple-touch-icon (180 by default).
        assert_eq!(pick(&links[..3]), Some(url("https://a.test/apple.png")));
        // Without either, the first other icon.
        assert_eq!(pick(&links[..2]), Some(url("https://a.test/16.png")));
        // SVG alone: nothing.
        assert_eq!(pick(&links[4..]), None);
        // Too big to keep: skipped.
        let huge = [link(
            "https://a.test/512.png",
            "icon",
            "512x512",
            "image/png",
        )];
        assert_eq!(pick(&huge), None);
    }

    #[test]
    fn pick_falls_back_to_favicon_ico() {
        let page = url("http://a.test:8080/x/y?q");
        let links = with_fallback(&page, Vec::new());
        assert_eq!(links.len(), 1);
        assert_eq!(links[0].rel, FALLBACK_REL);
        assert_eq!(pick(&links), Some(url("http://a.test:8080/favicon.ico")));
        // A declared icon wins over the fallback, whatever the order.
        let declared = vec![link("http://cdn.test/i.ico", "icon", "", "")];
        let links = with_fallback(&page, declared);
        assert_eq!(links.len(), 2);
        assert_eq!(pick(&links), Some(url("http://cdn.test/i.ico")));
        // No fallback twice, and none for a page off the web.
        let declared = vec![link("http://a.test:8080/favicon.ico", "icon", "", "")];
        assert_eq!(with_fallback(&page, declared).len(), 1);
        assert!(with_fallback(&url("about:blank"), Vec::new()).is_empty());
    }

    /// B5's rule, seen from the pick (R-2 of the review of part B): the net layer refuses a plain-http
    /// icon for an https page, so such a link must not be the one `pick` chooses, or the page ends
    /// with no icon when its own `/favicon.ico` was there.
    #[test]
    fn an_https_page_picks_among_https_links_only() {
        let page = url("https://a.test/x");
        let declared = vec![
            link("http://cdn.test/best.png", "icon", "32x32", "image/png"),
            link("https://cdn.test/ok.ico", "icon", "", ""),
        ];
        let links = with_fallback(&page, declared);
        let hrefs: Vec<&str> = links.iter().map(|l| l.href.as_str()).collect();
        assert_eq!(
            hrefs,
            ["https://cdn.test/ok.ico", "https://a.test/favicon.ico"]
        );
        assert_eq!(pick(&links), Some(url("https://cdn.test/ok.ico")));
        // Only the http link declared: the page's own `/favicon.ico` is what is left.
        let only_http = vec![link(
            "http://cdn.test/best.png",
            "icon",
            "32x32",
            "image/png",
        )];
        assert_eq!(
            pick(&with_fallback(&page, only_http)),
            Some(url("https://a.test/favicon.ico"))
        );
        // An http page may have both, as before.
        let plain = url("http://a.test/x");
        let declared = vec![
            link("http://cdn.test/best.png", "icon", "32x32", "image/png"),
            link("https://cdn.test/ok.ico", "icon", "", ""),
        ];
        assert_eq!(with_fallback(&plain, declared).len(), 3);
    }

    #[test]
    fn links_are_read_from_the_collectors_json() {
        let text = r#"[
            {"href":"https://a.test/i.png","rel":"Icon","sizes":"32x32","type":"IMAGE/PNG"},
            {"href":"javascript:alert(1)","rel":"icon","sizes":"","type":""},
            {"href":"data:image/png;base64,AAAA","rel":"icon","sizes":"","type":""},
            {"href":"https://u:p@a.test/i.png","rel":"icon","sizes":"","type":""},
            {"href":"file:///etc/passwd","rel":"icon","sizes":"","type":""},
            {"rel":"icon"},
            {"href":"https://a.test/b.ico","rel":"shortcut icon"}
        ]"#;
        let report = format!(r#"{{"page":"https://a.test/x#top","links":{text}}}"#);
        let (page, links) = report_from_json(&report).unwrap();
        assert_eq!(page, url("https://a.test/x#top"));
        assert_eq!(
            links,
            [
                link("https://a.test/i.png", "icon", "32x32", "image/png"),
                link("https://a.test/b.ico", "shortcut icon", "", ""),
            ]
        );
        // No page, or a page off the web: no report. Links that are not an array: none.
        assert_eq!(report_from_json(&format!(r#"{{"links":{text}}}"#)), None);
        assert_eq!(
            report_from_json(&format!(r#"{{"page":"about:blank","links":{text}}}"#)),
            None
        );
        assert_eq!(report_from_json("not json"), None);
        let (_, none) =
            report_from_json(r#"{"page":"https://a.test/","links":{"href":"x"}}"#).unwrap();
        assert!(none.is_empty());
        let many: Vec<String> = (0..40)
            .map(|i| format!(r#"{{"href":"https://a.test/{i}.png","rel":"icon"}}"#))
            .collect();
        let report = format!(
            r#"{{"page":"https://a.test/","links":[{}]}}"#,
            many.join(",")
        );
        assert_eq!(report_from_json(&report).unwrap().1.len(), MAX_LINKS);
    }
}
