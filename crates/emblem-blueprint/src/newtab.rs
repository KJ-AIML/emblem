//! Customization settings for the new-tab page (Atelier Drawer).
//!
//! Pure data and validation (L1, no I/O): persisted inside `Settings::new_tab` with the same
//! tolerant JSON decoding rules as `Settings` and `Flags` (missing, unknown, or wrong-typed fields
//! fall back to their own defaults without losing the rest of the settings file).

use std::collections::BTreeSet;
use std::fmt;

use schemars::JsonSchema;
use serde::de::value::MapAccessDeserializer;
use serde::de::{IgnoredAny, MapAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};
use url::{Host, Url};

/// The default contrast scrim opacity (0 to `NEWTAB_SCRIM_MAX`, percent) over wallpapers.
pub const NEWTAB_SCRIM_DEFAULT: u8 = 36;
/// The darkest contrast scrim allowed (percent), keeping the wallpaper visible behind the veil.
pub const NEWTAB_SCRIM_MAX: u8 = 75;
/// The most pinned shortcuts the new-tab page keeps.
pub const NEWTAB_MAX_PINS: usize = 24;
/// The most auto-history hosts that can be dismissed from the new-tab page.
pub const NEWTAB_MAX_HIDDEN: usize = 200;
/// The most characters kept in a pinned shortcut's display label.
pub const NEWTAB_MAX_LABEL_CHARS: usize = 48;
/// The longest local wallpaper file name allowed (a single safe file name, never a path).
pub const NEWTAB_MAX_WALLPAPER_NAME: usize = 80;

/// What draws behind the new-tab page's search card and tiles.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum NewTabCanvas {
    /// Flat space-tinted card colour (Emblem's default).
    #[default]
    Tint,
    /// Soft atmospheric accent bloom over the space card.
    Bloom,
    /// Subtle architectural dot matrix over the space card.
    Dots,
    /// Subtle blueprint hairline grid with a soft accent wash.
    Grid,
    /// Built-in procedural wallpaper preset or a user-chosen local image file + contrast scrim.
    Wallpaper,
}

impl NewTabCanvas {
    /// Every style in drawer order.
    pub const ALL: [NewTabCanvas; 5] = [
        NewTabCanvas::Tint,
        NewTabCanvas::Bloom,
        NewTabCanvas::Dots,
        NewTabCanvas::Grid,
        NewTabCanvas::Wallpaper,
    ];

    /// Short human label for the Atelier Drawer.
    pub const fn label(self) -> &'static str {
        match self {
            NewTabCanvas::Tint => "Space Tint",
            NewTabCanvas::Bloom => "Soft Bloom",
            NewTabCanvas::Dots => "Studio Dots",
            NewTabCanvas::Grid => "Blueprint Grid",
            NewTabCanvas::Wallpaper => "Wallpaper",
        }
    }
}

/// Built-in local procedural wallpaper presets (zero network, R2).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum WallpaperPreset {
    #[default]
    Kyoto,
    Nordic,
    Horizon,
    Paper,
}

impl WallpaperPreset {
    /// Every built-in preset in drawer order.
    pub const ALL: [WallpaperPreset; 4] = [
        WallpaperPreset::Kyoto,
        WallpaperPreset::Nordic,
        WallpaperPreset::Horizon,
        WallpaperPreset::Paper,
    ];

    /// Human label for the preset swatch.
    pub const fn label(self) -> &'static str {
        match self {
            WallpaperPreset::Kyoto => "Kyoto Dusk",
            WallpaperPreset::Nordic => "Nordic Mist",
            WallpaperPreset::Horizon => "Cobalt Horizon",
            WallpaperPreset::Paper => "Studio Paper",
        }
    }

    /// Whether this preset has a light ground that keeps dark ink readable in light mode.
    pub const fn is_light_friendly(self) -> bool {
        matches!(self, WallpaperPreset::Paper)
    }
}

/// Which tiles appear below the search card on a non-private blank tab.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum TileSource {
    /// User-pinned shortcuts first, then top visited sites from history (excluding hidden hosts).
    #[default]
    All,
    /// Only user-pinned shortcuts; auto-history tiles are omitted.
    Pinned,
    /// Hide the shortcut grid completely.
    Off,
}

impl TileSource {
    /// Every source option in segmented-control order.
    pub const ALL: [TileSource; 3] = [TileSource::All, TileSource::Pinned, TileSource::Off];

    /// Label for the segmented control in the Atelier Drawer.
    pub const fn label(self) -> &'static str {
        match self {
            TileSource::All => "Auto + Pins",
            TileSource::Pinned => "Pinned Only",
            TileSource::Off => "Hide",
        }
    }
}

/// One user-pinned shortcut on the new-tab page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct NewTabShortcut {
    /// Display label under the tile (1..=48 characters, no control characters).
    pub label: String,
    /// Web address (`http://` or `https://`, credentials stripped).
    pub url: String,
}

/// Clamps a stored or requested scrim percentage into `0..=NEWTAB_SCRIM_MAX`.
pub fn clamp_newtab_scrim(raw: u64) -> u8 {
    let clamped = raw.min(u64::from(NEWTAB_SCRIM_MAX));
    u8::try_from(clamped).unwrap_or(NEWTAB_SCRIM_DEFAULT)
}

/// Returns true iff `name` is a single safe local wallpaper image filename (no path separators,
/// no parent traversal, ASCII identifier characters only, supported raster image extension).
pub fn is_safe_wallpaper_filename(name: &str) -> bool {
    if name.is_empty() || name.len() > NEWTAB_MAX_WALLPAPER_NAME {
        return false;
    }
    if name.starts_with('.') || name.contains("..") {
        return false;
    }
    if !name
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    {
        return false;
    }
    let lower = name.to_ascii_lowercase();
    lower.ends_with(".png")
        || lower.ends_with(".jpg")
        || lower.ends_with(".jpeg")
        || lower.ends_with(".webp")
}

/// Normalises a site key (host with optional non-default `:port`, lowercase, without leading `www.`
/// or trailing `.`). Returns `None` for empty strings, paths, whitespace, or control characters.
pub fn normalize_site_key(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_end_matches('.');
    if trimmed.is_empty() || trimmed.len() > 255 {
        return None;
    }
    if trimmed
        .chars()
        .any(|c| c.is_whitespace() || c.is_control() || matches!(c, '/' | '\\' | '?' | '#' | '@'))
    {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    let stripped = lower.strip_prefix("www.").unwrap_or(&lower);
    let stripped = stripped.trim_end_matches('.');
    (!stripped.is_empty()).then(|| stripped.to_owned())
}

/// Extracts the normalised site key (`example.com`, `127.0.0.1:8080`, `[::1]:3000`) from a web URL.
pub fn site_key_from_url(raw_url: &str) -> Option<String> {
    let parsed = Url::parse(raw_url).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }
    let host = parsed.host_str()?;
    let combined = match parsed.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_owned(),
    };
    normalize_site_key(&combined)
}

/// Cleans and validates a user-supplied shortcut `(label, raw_url)`:
/// - accepts `https://...`, `http://...`, or a bare host/path (`github.com/org` -> `https://github.com/org`);
/// - requires a real web host (a domain containing `.`, `localhost`, or an IP literal);
/// - strips any embedded URL credentials (`user:pass@`);
/// - trims the label, removes control characters, caps at `NEWTAB_MAX_LABEL_CHARS`, and defaults
///   an empty label to the site key (`github.com`).
pub fn sanitize_shortcut(label: &str, raw_url: &str) -> Option<NewTabShortcut> {
    let raw_url = raw_url.trim();
    if raw_url.is_empty() || raw_url.chars().any(char::is_control) {
        return None;
    }
    let candidate = if raw_url.contains("://") {
        raw_url.to_owned()
    } else if raw_url.contains(':') && !raw_url.starts_with('[') && !looks_like_host_port(raw_url) {
        // Explicit non-http scheme such as `javascript:alert(1)` or `mailto:a@b`.
        return None;
    } else {
        format!("https://{raw_url}")
    };
    let mut parsed = Url::parse(&candidate).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }
    match parsed.host()? {
        Host::Domain(domain) => {
            if domain.is_empty() || (domain != "localhost" && !domain.contains('.')) {
                return None;
            }
        }
        Host::Ipv4(_) | Host::Ipv6(_) => {}
    }
    let _ = parsed.set_username("");
    let _ = parsed.set_password(None);
    let url = parsed.to_string();
    let fallback_label = site_key_from_url(&url)?;
    let cleaned_label: String = label
        .trim()
        .chars()
        .filter(|c| !c.is_control())
        .take(NEWTAB_MAX_LABEL_CHARS)
        .collect();
    let final_label = if cleaned_label.is_empty() {
        fallback_label
    } else {
        cleaned_label
    };
    Some(NewTabShortcut {
        label: final_label,
        url,
    })
}

/// True when `raw` looks like `host:port[/...]` (e.g. `localhost:3000` or `127.0.0.1:8080/app`)
/// rather than a URI scheme such as `javascript:void(0)`.
fn looks_like_host_port(raw: &str) -> bool {
    let authority = raw.split('/').next().unwrap_or(raw);
    let Some((host, port)) = authority.rsplit_once(':') else {
        return false;
    };
    !host.is_empty() && !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit())
}

/// All customization preferences for Emblem's new-tab page.
///
/// Deserialisation is forgiving, matching `Settings` and `Flags`:
/// - missing fields take `NewTabSettings::default()`;
/// - unknown fields are ignored;
/// - wrong-typed or unknown enum values fall back for that field only;
/// - all values are clamped and sanitised on read (`sanitized`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(default)]
pub struct NewTabSettings {
    /// Background canvas treatment (`tint`, `bloom`, `dots`, `grid`, `wallpaper`).
    pub canvas: NewTabCanvas,
    /// Built-in local procedural preset used when `canvas == Wallpaper` and no local file is set.
    pub wallpaper_preset: WallpaperPreset,
    /// Single safe file name inside `<world_dir>/wallpapers/` for a user-uploaded local image.
    pub wallpaper_file: Option<String>,
    /// Contrast scrim darkness (0..=75 %) painted over wallpapers so text stays readable.
    pub scrim: u8,
    /// Which tiles appear under the search card (`all`, `pinned`, `off`).
    pub tile_source: TileSource,
    /// Whether site titles render beneath each tile icon.
    pub show_titles: bool,
    /// Compact 5-column tile layout instead of classic 4-column tiles.
    pub compact_tiles: bool,
    /// User-pinned shortcuts in display order (capped at `NEWTAB_MAX_PINS`).
    pub pinned_shortcuts: Vec<NewTabShortcut>,
    /// Auto-history site keys dismissed by the user (capped at `NEWTAB_MAX_HIDDEN`).
    pub hidden_hosts: BTreeSet<String>,
}

impl Default for NewTabSettings {
    fn default() -> Self {
        NewTabSettings {
            canvas: NewTabCanvas::Tint,
            wallpaper_preset: WallpaperPreset::Kyoto,
            wallpaper_file: None,
            scrim: NEWTAB_SCRIM_DEFAULT,
            tile_source: TileSource::All,
            show_titles: true,
            compact_tiles: false,
            pinned_shortcuts: Vec::new(),
            hidden_hosts: BTreeSet::new(),
        }
    }
}

impl NewTabSettings {
    /// Returns a clean, bounded copy of `self`: clamps `scrim`, drops unsafe wallpaper file names,
    /// validates & deduplicates `pinned_shortcuts`, and normalises & caps `hidden_hosts`.
    pub fn sanitized(self) -> NewTabSettings {
        let wallpaper_file = self
            .wallpaper_file
            .filter(|name| is_safe_wallpaper_filename(name));
        let mut seen_urls = BTreeSet::new();
        let mut pinned_shortcuts = Vec::new();
        for item in self.pinned_shortcuts {
            if pinned_shortcuts.len() >= NEWTAB_MAX_PINS {
                break;
            }
            if let Some(clean) = sanitize_shortcut(&item.label, &item.url)
                && seen_urls.insert(clean.url.clone())
            {
                pinned_shortcuts.push(clean);
            }
        }
        let mut hidden_hosts = BTreeSet::new();
        for host in self.hidden_hosts {
            if hidden_hosts.len() >= NEWTAB_MAX_HIDDEN {
                break;
            }
            if let Some(clean) = normalize_site_key(&host) {
                hidden_hosts.insert(clean);
            }
        }
        NewTabSettings {
            canvas: self.canvas,
            wallpaper_preset: self.wallpaper_preset,
            wallpaper_file,
            scrim: clamp_newtab_scrim(u64::from(self.scrim)),
            tile_source: self.tile_source,
            show_titles: self.show_titles,
            compact_tiles: self.compact_tiles,
            pinned_shortcuts,
            hidden_hosts,
        }
    }
}

/// The sites of the new-tab page that a Space can have of its own: what the person pinned and what
/// they dismissed. The rest of `NewTabSettings` (the canvas, which tiles, titles, density) is the
/// same in every Space.
///
/// Read as `NewTabSettings` reads the same two fields: a missing or wrong-typed one is empty, and
/// both are cleaned and capped (`NewTabSettings::sanitized`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct NewTabSites {
    /// `NewTabSettings::pinned_shortcuts`.
    pub pinned_shortcuts: Vec<NewTabShortcut>,
    /// `NewTabSettings::hidden_hosts`.
    pub hidden_hosts: BTreeSet<String>,
}

impl NewTabSites {
    /// A clean, bounded copy, by the rules of `NewTabSettings::sanitized`.
    pub fn sanitized(self) -> NewTabSites {
        NewTabSettings::default()
            .with_sites(self)
            .sanitized()
            .into_sites()
    }
}

impl NewTabSettings {
    /// The sites in these settings.
    pub fn sites(&self) -> NewTabSites {
        NewTabSites {
            pinned_shortcuts: self.pinned_shortcuts.clone(),
            hidden_hosts: self.hidden_hosts.clone(),
        }
    }

    /// The sites, taken out.
    fn into_sites(self) -> NewTabSites {
        NewTabSites {
            pinned_shortcuts: self.pinned_shortcuts,
            hidden_hosts: self.hidden_hosts,
        }
    }

    /// These settings with `sites` in place of their own.
    pub fn with_sites(self, sites: NewTabSites) -> NewTabSettings {
        NewTabSettings {
            pinned_shortcuts: sites.pinned_shortcuts,
            hidden_hosts: sites.hidden_hosts,
            ..self
        }
    }
}

impl<'de> Deserialize<'de> for NewTabSites {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        NewTabSettings::deserialize(deserializer).map(NewTabSettings::into_sites)
    }
}

impl<'de> Deserialize<'de> for NewTabSettings {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct NewTabVisitor;

        impl<'de> Visitor<'de> for NewTabVisitor {
            type Value = NewTabSettings;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a new-tab settings object")
            }

            fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<NewTabSettings, A::Error> {
                StoredNewTab::deserialize(MapAccessDeserializer::new(map)).map(NewTabSettings::from)
            }
        }

        deserializer.deserialize_map(NewTabVisitor)
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct StoredNewTab {
    #[serde(deserialize_with = "tolerant")]
    canvas: Option<NewTabCanvas>,
    #[serde(deserialize_with = "tolerant")]
    wallpaper_preset: Option<WallpaperPreset>,
    #[serde(deserialize_with = "tolerant")]
    wallpaper_file: Option<Option<String>>,
    #[serde(deserialize_with = "tolerant")]
    scrim: Option<u64>,
    #[serde(deserialize_with = "tolerant")]
    tile_source: Option<TileSource>,
    #[serde(deserialize_with = "tolerant")]
    show_titles: Option<bool>,
    #[serde(deserialize_with = "tolerant")]
    compact_tiles: Option<bool>,
    #[serde(deserialize_with = "tolerant")]
    pinned_shortcuts: Option<Vec<NewTabShortcut>>,
    #[serde(deserialize_with = "tolerant")]
    hidden_hosts: Option<BTreeSet<String>>,
}

impl From<StoredNewTab> for NewTabSettings {
    fn from(stored: StoredNewTab) -> Self {
        let default = NewTabSettings::default();
        NewTabSettings {
            canvas: stored.canvas.unwrap_or(default.canvas),
            wallpaper_preset: stored.wallpaper_preset.unwrap_or(default.wallpaper_preset),
            wallpaper_file: stored.wallpaper_file.unwrap_or(default.wallpaper_file),
            scrim: stored.scrim.map_or(default.scrim, clamp_newtab_scrim),
            tile_source: stored.tile_source.unwrap_or(default.tile_source),
            show_titles: stored.show_titles.unwrap_or(default.show_titles),
            compact_tiles: stored.compact_tiles.unwrap_or(default.compact_tiles),
            pinned_shortcuts: stored.pinned_shortcuts.unwrap_or(default.pinned_shortcuts),
            hidden_hosts: stored.hidden_hosts.unwrap_or(default.hidden_hosts),
        }
        .sanitized()
    }
}

fn tolerant<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Lenient<T> {
        Known(T),
        Unknown(IgnoredAny),
    }
    Ok(match Lenient::<T>::deserialize(deserializer)? {
        Lenient::Known(value) => Some(value),
        Lenient::Unknown(_) => None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_preserve_classic_emblem_new_tab() {
        let cfg = NewTabSettings::default();
        assert_eq!(cfg.canvas, NewTabCanvas::Tint);
        assert_eq!(cfg.wallpaper_preset, WallpaperPreset::Kyoto);
        assert_eq!(cfg.wallpaper_file, None);
        assert_eq!(cfg.scrim, 36);
        assert_eq!(cfg.tile_source, TileSource::All);
        assert!(cfg.show_titles);
        assert!(!cfg.compact_tiles);
        assert!(cfg.pinned_shortcuts.is_empty());
        assert!(cfg.hidden_hosts.is_empty());
    }

    #[test]
    fn tolerant_deserialization_keeps_valid_fields_and_falls_back_on_bad_ones() {
        let parsed: NewTabSettings = serde_json::from_str(
            r#"{
                "canvas": "aurora_future",
                "wallpaper_preset": "nordic",
                "scrim": 999,
                "tile_source": "pinned",
                "show_titles": "nope",
                "compact_tiles": true,
                "future_field": [1, 2, 3]
            }"#,
        )
        .unwrap();
        assert_eq!(parsed.canvas, NewTabCanvas::Tint);
        assert_eq!(parsed.wallpaper_preset, WallpaperPreset::Nordic);
        assert_eq!(parsed.scrim, NEWTAB_SCRIM_MAX);
        assert_eq!(parsed.tile_source, TileSource::Pinned);
        assert!(parsed.show_titles);
        assert!(parsed.compact_tiles);
    }

    #[test]
    fn wallpaper_filename_validation_blocks_path_traversal_and_bad_extensions() {
        for good in [
            "wallpaper-1700000000.png",
            "bg_01.jpg",
            "photo.JPEG",
            "studio.webp",
        ] {
            assert!(is_safe_wallpaper_filename(good), "{good}");
        }
        for bad in [
            "",
            ".hidden.png",
            "../escape.png",
            "a/b.png",
            "a\\b.png",
            "C:\\Windows\\win.png",
            "foo..bar.png",
            "script.svg",
            "file.exe",
            "has space.png",
            &format!("{}.png", "a".repeat(80)),
        ] {
            assert!(!is_safe_wallpaper_filename(bad), "{bad}");
        }
    }

    #[test]
    fn shortcut_sanitization_normalizes_urls_strips_credentials_and_rejects_unsafe_schemes() {
        let gh = sanitize_shortcut("  GitHub\t", "github.com").unwrap();
        assert_eq!(gh.label, "GitHub");
        assert_eq!(gh.url, "https://github.com/");

        let local = sanitize_shortcut("", "localhost:5173/app").unwrap();
        assert_eq!(local.label, "localhost:5173");
        assert_eq!(local.url, "https://localhost:5173/app");

        let creds =
            sanitize_shortcut("Mail", "https://alice:secret@mail.example.com/inbox").unwrap();
        assert_eq!(creds.url, "https://mail.example.com/inbox");
        assert!(!creds.url.contains("secret"));

        for bad in [
            "",
            "   ",
            "not-a-host",
            "javascript:alert(1)",
            "file:///etc/passwd",
            "emblem://settings",
            "data:text/html,hi",
            "https://",
        ] {
            assert_eq!(sanitize_shortcut("Bad", bad), None, "{bad}");
        }
    }

    #[test]
    fn sanitize_caps_pins_and_hidden_hosts_and_deduplicates() {
        let mut pins = Vec::new();
        for i in 0..40 {
            pins.push(NewTabShortcut {
                label: format!("Site {i}"),
                url: format!("https://s{i}.example.com/"),
            });
        }
        // Add duplicate of the first entry and an invalid entry.
        pins.insert(
            1,
            NewTabShortcut {
                label: "Duplicate".to_owned(),
                url: "https://s0.example.com/".to_owned(),
            },
        );
        pins.insert(
            0,
            NewTabShortcut {
                label: "Bad".to_owned(),
                url: "javascript:void(0)".to_owned(),
            },
        );
        let mut hidden = BTreeSet::new();
        hidden.insert("WWW.Accounts.Google.com.".to_owned());
        hidden.insert("accounts.google.com".to_owned());
        hidden.insert("bad/path".to_owned());
        for i in 0..250 {
            hidden.insert(format!("h{i:03}.example.com"));
        }
        let cfg = NewTabSettings {
            canvas: NewTabCanvas::Wallpaper,
            wallpaper_preset: WallpaperPreset::Horizon,
            wallpaper_file: Some("../evil.png".to_owned()),
            scrim: 200,
            tile_source: TileSource::All,
            show_titles: false,
            compact_tiles: true,
            pinned_shortcuts: pins,
            hidden_hosts: hidden,
        }
        .sanitized();

        assert_eq!(cfg.wallpaper_file, None);
        assert_eq!(cfg.scrim, NEWTAB_SCRIM_MAX);
        assert_eq!(cfg.pinned_shortcuts.len(), NEWTAB_MAX_PINS);
        assert_eq!(cfg.pinned_shortcuts[0].url, "https://s0.example.com/");
        assert_eq!(cfg.pinned_shortcuts[1].url, "https://s1.example.com/");
        assert_eq!(cfg.hidden_hosts.len(), NEWTAB_MAX_HIDDEN);
        assert!(cfg.hidden_hosts.contains("accounts.google.com"));
        assert!(!cfg.hidden_hosts.contains("bad/path"));
    }

    #[test]
    fn round_trip_through_serde_preserves_every_field() {
        let cfg = NewTabSettings {
            canvas: NewTabCanvas::Grid,
            wallpaper_preset: WallpaperPreset::Paper,
            wallpaper_file: Some("wallpaper-42.webp".to_owned()),
            scrim: 48,
            tile_source: TileSource::Pinned,
            show_titles: false,
            compact_tiles: true,
            pinned_shortcuts: vec![NewTabShortcut {
                label: "Docs".to_owned(),
                url: "https://docs.rs/".to_owned(),
            }],
            hidden_hosts: BTreeSet::from(["accounts.google.com".to_owned()]),
        };
        let json = serde_json::to_string(&cfg).unwrap();
        let back: NewTabSettings = serde_json::from_str(&json).unwrap();
        assert_eq!(back, cfg);
    }

    #[test]
    fn the_sites_can_be_taken_out_and_put_back_and_the_rest_stays() {
        let pin = |host: &str| NewTabShortcut {
            label: host.to_owned(),
            url: format!("https://{host}/"),
        };
        let shared = NewTabSettings {
            canvas: NewTabCanvas::Dots,
            compact_tiles: true,
            pinned_shortcuts: vec![pin("shared.example")],
            ..NewTabSettings::default()
        };
        let own = NewTabSites {
            pinned_shortcuts: vec![pin("own.example")],
            hidden_hosts: BTreeSet::from(["gone.example".to_owned()]),
        };
        let shown = shared.clone().with_sites(own.clone());
        assert_eq!(shown.sites(), own);
        assert_eq!(shown.with_sites(shared.sites()), shared);
    }

    #[test]
    fn stored_sites_are_read_cleaned_and_capped_as_the_settings_are() {
        let read = |json: &str| serde_json::from_str::<NewTabSites>(json);
        assert_eq!(read("{}").unwrap(), NewTabSites::default());
        let half = read(r#"{"pinned_shortcuts":7,"hidden_hosts":["WWW.A.example."]}"#).unwrap();
        assert!(half.pinned_shortcuts.is_empty());
        assert_eq!(half.hidden_hosts, BTreeSet::from(["a.example".to_owned()]));
        for none in ["null", "3", "[]", r#""x""#] {
            assert!(read(none).is_err(), "{none}");
        }
        let many = NewTabSites {
            pinned_shortcuts: (0..NEWTAB_MAX_PINS + 5)
                .map(|n| NewTabShortcut {
                    label: "x".repeat(NEWTAB_MAX_LABEL_CHARS + 5),
                    url: format!("https://user:pw@s{n}.example/"),
                })
                .collect(),
            hidden_hosts: (0..NEWTAB_MAX_HIDDEN + 5)
                .map(|n| format!("h{n}.example"))
                .collect(),
        };
        let stored = read(&serde_json::to_string(&many).unwrap()).unwrap();
        assert_eq!(stored, many.sanitized());
        assert_eq!(stored.pinned_shortcuts.len(), NEWTAB_MAX_PINS);
        assert_eq!(stored.hidden_hosts.len(), NEWTAB_MAX_HIDDEN);
        assert_eq!(stored.pinned_shortcuts[0].url, "https://s0.example/");
        assert_eq!(
            stored.pinned_shortcuts[0].label.chars().count(),
            NEWTAB_MAX_LABEL_CHARS
        );
    }
}
