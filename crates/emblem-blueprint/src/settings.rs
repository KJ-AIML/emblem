//! The settings schema and its defaults. The Settings page is generated from this schema
//! (ADR-001 F11), so a setting cannot exist without a switch.

use crate::Flags;
use crate::fields::{FieldKind, FieldMeta, Section};
use crate::look::{TintStrength, WindowStyle};
use crate::newtab::NewTabSettings;
use schemars::JsonSchema;
use serde::de::value::MapAccessDeserializer;
use serde::de::{IgnoredAny, MapAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};
use std::collections::BTreeSet;
use std::fmt;

/// Where the tab strip sits. `Left` (the sidebar) is the default; a stored `top` stays on top.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum TabsPosition {
    Top,
    Left,
}

/// How the sidebar changes when the person goes to another Space (`space_motion`). It does
/// nothing while the `spaces` flag is off, and it is not played while the system asks for reduced
/// motion (the Space just changes). `Slide` is the default.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum SpaceMotion {
    /// The list changes at once.
    None,
    /// The old list slides out and the new one slides in from the side the person went.
    #[default]
    Slide,
    /// The lists cross-fade, the name rolls, and the new Space's colour washes in from that side.
    Fade,
    /// During a two-finger swipe the list follows the fingers; let go past the middle (or flick)
    /// and it carries on to the next Space, short of that it springs back.
    Follow,
}

impl SpaceMotion {
    /// Every motion, in the order the pickers list them.
    pub const ALL: [SpaceMotion; 4] = [
        SpaceMotion::None,
        SpaceMotion::Slide,
        SpaceMotion::Fade,
        SpaceMotion::Follow,
    ];

    /// The value `settings.set space_motion` takes for this motion (the serde name).
    pub fn value(self) -> &'static str {
        match self {
            SpaceMotion::None => "none",
            SpaceMotion::Slide => "slide",
            SpaceMotion::Fade => "fade",
            SpaceMotion::Follow => "follow",
        }
    }

    /// The short name a picker shows.
    pub fn label(self) -> &'static str {
        match self {
            SpaceMotion::None => "None",
            SpaceMotion::Slide => "Slide",
            SpaceMotion::Fade => "Fade",
            SpaceMotion::Follow => "Follows your fingers",
        }
    }

    /// One line saying what it looks like.
    pub fn blurb(self) -> &'static str {
        match self {
            SpaceMotion::None => "The list changes at once.",
            SpaceMotion::Slide => "The tabs slide out and the next Space's slide in.",
            SpaceMotion::Fade => "The tabs fade across and the Space's colour washes in.",
            SpaceMotion::Follow => {
                "The list moves with two fingers on the sidebar, like a desktop."
            }
        }
    }
}

/// The width of the sidebar in points when the person has not dragged it: 200 (the reference's is
/// about 184; P6 tuning moved it from 240 to 208 and then, by a ruling, to 200; a width already
/// stored, 240 and 208 included, is read as it is).
pub const SIDEBAR_WIDTH_DEFAULT: u32 = 200;
/// The narrowest the sidebar can be kept: 180 points.
pub const SIDEBAR_WIDTH_MIN: u32 = 180;
/// The widest the sidebar can be kept: 420 points.
pub const SIDEBAR_WIDTH_MAX: u32 = 420;

/// `width` kept within `SIDEBAR_WIDTH_MIN..=SIDEBAR_WIDTH_MAX`: what reading a stored width and
/// `window.setSidebarWidth` both do, so a width in `Settings` is never a sliver or the screen.
pub fn clamp_sidebar_width(width: u64) -> u32 {
    let kept = width.clamp(u64::from(SIDEBAR_WIDTH_MIN), u64::from(SIDEBAR_WIDTH_MAX));
    // Within the two limits, which are `u32`s: the conversion cannot fail.
    u32::try_from(kept).unwrap_or(SIDEBAR_WIDTH_DEFAULT)
}

/// The engine the field sends a search to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum SearchEngine {
    DuckDuckGo,
    Google,
    Bing,
    Kagi,
    Brave,
    Ecosia,
    Startpage,
}

impl SearchEngine {
    /// The engine's public search URL up to and including `q=`.
    fn search_prefix(&self) -> &'static str {
        match self {
            SearchEngine::DuckDuckGo => "https://duckduckgo.com/?q=",
            SearchEngine::Google => "https://www.google.com/search?q=",
            SearchEngine::Bing => "https://www.bing.com/search?q=",
            SearchEngine::Kagi => "https://kagi.com/search?q=",
            SearchEngine::Brave => "https://search.brave.com/search?q=",
            SearchEngine::Ecosia => "https://www.ecosia.org/search?q=",
            SearchEngine::Startpage => "https://www.startpage.com/do/search?q=",
        }
    }

    /// The URL that searches for `q`: form-urlencoded, so a space is `+` and `&` is `%26`.
    pub fn query_url(&self, q: &str) -> String {
        let mut url = String::from(self.search_prefix());
        url.extend(url::form_urlencoded::byte_serialize(q.as_bytes()));
        url
    }
}

/// Everything the person can change.
///
/// Reading is forgiving, because the file may come from another version of Emblem:
/// - a missing field takes its value from `Settings::default()`;
/// - an unknown field (a newer version's) is ignored: do not add `deny_unknown_fields`;
/// - a field whose value is unknown or of the wrong type (a newer version's search engine, a
///   string where a bool belongs) takes its own default, and every other field is still read.
///
/// Only a value that is not a JSON object is an error (a number, a string, `null`, an array), so
/// the store can quarantine such a record. The tolerant reading lives in `Stored` and needs a
/// self-describing format such as JSON. `Deserialize` is written by hand, not
/// derived with `#[serde(from)]`, because `JsonSchema` follows `from` and would describe `Stored`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(default)]
pub struct Settings {
    /// How the window is drawn: flat (`Classic`, the default), raised (`Soft`), or lit by the
    /// Space's colour (`Space`).
    pub window_style: WindowStyle,
    /// How much of the Space's colour `WindowStyle::Space` shows.
    pub tint_strength: TintStrength,
    /// Where the tab strip sits: `Left` (the sidebar, the default) or `Top`.
    pub tabs_position: TabsPosition,
    /// A background tab sleeps after this long unused.
    pub sleep_after_ms: u64,
    /// The memory-pressure warning shows after this long.
    pub pressure_warning_ms: u64,
    /// Tracker and ad blocking.
    pub shield: bool,
    /// Hosts where the shield is paused.
    pub shield_paused_hosts: BTreeSet<String>,
    /// The engine for searches typed in the field.
    pub search_engine: SearchEngine,
    /// The local script socket (`emblem-bench`). Off until turned on.
    pub script_socket: bool,
    /// Agent access to this profile (ADR-010): AI agents may ask to connect, and each one is shown
    /// to the person and approved or denied in Emblem's own window. Off until turned on (R6);
    /// never turned on by a command-line flag or the environment.
    pub agent_access: bool,
    /// Touch ID for agent actions on banking, email and health sites (ADR-010 decision 5, MCP
    /// 3e-ii): a held call on a site of the built-in table (`emblem_domain::high_risk`) needs Touch
    /// ID or the Mac's password after **Allow once**. On by default: it is a safety layer on Agent
    /// access, which is itself off until turned on (R6), not a feature of its own.
    pub agent_confirm_builtin: bool,
    /// The person's own sites (host names, each covering its subdomains) where a held agent call
    /// needs Touch ID or the Mac's password too. Empty by default.
    pub agent_confirm_hosts: BTreeSet<String>,
    /// May the person give an agent **Full access** (ADR-015): approve it once, and it works for
    /// hours without asking for each site and each submit? Only then does the approval sheet offer
    /// it. Off until turned on (R6).
    pub agent_full_access: bool,
    /// Hosts whose tabs never sleep.
    pub keep_awake_hosts: BTreeSet<String>,
    /// How the sidebar changes when the person goes to another Space (`SpaceMotion`).
    pub space_motion: SpaceMotion,
    /// Sites (registrable domains, `example.com`) whose pages may open a tab without a click or
    /// a key first (inv #9: the pop-up ledger). Added by "Always allow" (`popup.allowSite`).
    pub popup_sites: BTreeSet<String>,
    /// Sites (exact hosts, `meet.google.com`) that may use the camera (#80): added by **Allow**
    /// on a page's question in a normal tab, while `flags.site_permissions` is on. Removing one
    /// makes the site ask again.
    pub camera_sites: BTreeSet<String>,
    /// The same for the microphone.
    pub microphone_sites: BTreeSet<String>,
    /// How wide the sidebar is, in points: 200 until the person drags its edge
    /// (`window.setSidebarWidth`). Read within 180 to 420 (`clamp_sidebar_width`); a value that is
    /// not a whole number takes the default. Not on the Settings page: it has no control there, the
    /// drag handle is its control.
    pub sidebar_width: u32,
    /// Has the Welcome page (`emblem://welcome`) been shown in this world? False until it first
    /// opens; `page.open {page: "welcome"}` sets it then (not when it ends, so a crash cannot show
    /// it again). The launch shows the page only to a new profile without this marker. Not on the
    /// Settings page: Emblem > Welcome… is its way back.
    pub welcome_shown: bool,
    /// Appearance and shortcut preferences for blank new-tab pages (Atelier Drawer). Written by
    /// `window.setNewTab` directly from the new-tab page's Customize drawer; not on the Settings
    /// page.
    pub new_tab: NewTabSettings,
    /// One switch per add-on, all off until turned on (R6), but the graduated ones (ADR-013). The
    /// Settings page lists them from the schema, so a flag cannot exist without its switch.
    pub flags: Flags,
    /// The graduated flags (`flags::GRADUATED`, ADR-013) this profile has had turned on once. A
    /// profile written before a flag graduated has it turned on once when it is read, and the name
    /// lands here, so the person's later choice stands. Not on the Settings page.
    pub graduated: BTreeSet<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            window_style: WindowStyle::default(),
            tint_strength: TintStrength::default(),
            tabs_position: TabsPosition::Left,
            sleep_after_ms: 900_000,
            pressure_warning_ms: 300_000,
            shield: true,
            shield_paused_hosts: BTreeSet::new(),
            search_engine: SearchEngine::DuckDuckGo,
            script_socket: false,
            agent_access: false,
            agent_confirm_builtin: true,
            agent_confirm_hosts: BTreeSet::new(),
            agent_full_access: false,
            keep_awake_hosts: BTreeSet::new(),
            space_motion: SpaceMotion::default(),
            popup_sites: BTreeSet::new(),
            camera_sites: BTreeSet::new(),
            microphone_sites: BTreeSet::new(),
            sidebar_width: SIDEBAR_WIDTH_DEFAULT,
            welcome_shown: false,
            new_tab: NewTabSettings::default(),
            flags: Flags::default(),
            graduated: crate::flags::GRADUATED
                .iter()
                .map(|name| (*name).to_owned())
                .collect(),
        }
    }
}

impl Settings {
    /// What the Settings page shows of each setting, in the page's order. `flags` is not listed:
    /// its entries are `Flags::fields()`. Tests tie the list to the struct.
    pub fn fields() -> &'static [FieldMeta] {
        const ONE_MINUTE: u64 = 60_000;
        const ONE_HOUR: u64 = 60 * ONE_MINUTE;
        const FIELDS: &[FieldMeta] = &[
            FieldMeta::new(
                "window_style",
                Section::Appearance,
                "Window style",
                "How the window is drawn: flat, raised by soft light and shadow, or lit from the top by the Space's colour.",
                FieldKind::Choice(&[
                    ("classic", "Classic"),
                    ("soft", "Soft"),
                    ("space", "Space Light"),
                ]),
            ),
            FieldMeta::new(
                "tint_strength",
                Section::Appearance,
                "Strength",
                "How much of the colour shows in the sidebar with Space Light.",
                FieldKind::Choice(&[
                    ("subtle", "Subtle"),
                    ("medium", "Medium"),
                    ("strong", "Strong"),
                ]),
            ),
            FieldMeta::new(
                "tabs_position",
                Section::Tabs,
                "Tab strip position",
                "Where the tabs sit: down the left side of the window, in the sidebar with the address field (the default; \u{2318}S folds it away, and the window's left edge brings it back), or along the top.",
                FieldKind::Choice(&[("top", "Top"), ("left", "Left")]),
            ),
            FieldMeta::new(
                "sleep_after_ms",
                Section::Tabs,
                "Put unused tabs to sleep after",
                "A tab in the background gives its memory back after this long unused, and reloads when you return to it.",
                FieldKind::Duration {
                    min_ms: ONE_MINUTE,
                    max_ms: 24 * ONE_HOUR,
                    step_ms: 5 * ONE_MINUTE,
                },
            ),
            FieldMeta::new(
                "pressure_warning_ms",
                Section::Tabs,
                "Sleep sooner when memory is low",
                "While the Mac is short of memory, unused tabs sleep after this long. It cannot be longer than \"Put unused tabs to sleep after\".",
                FieldKind::Duration {
                    min_ms: ONE_MINUTE,
                    max_ms: ONE_HOUR,
                    step_ms: ONE_MINUTE,
                },
            ),
            FieldMeta::new(
                "keep_awake_hosts",
                Section::Tabs,
                "Never put these sites to sleep",
                "Tabs on these sites stay loaded in the background, for a call or a live page. Each entry matches that exact site name, not its subdomains.",
                FieldKind::HostSet,
            ),
            FieldMeta::new(
                "space_motion",
                Section::Tabs,
                "Moving between Spaces",
                "How the sidebar changes when you go to another Space: at once, sliding, fading with the new Space's colour washing in, or following two fingers swiped sideways on the sidebar. It needs Spaces, and it stays still while the system's Reduce Motion is on.",
                FieldKind::Choice(&[
                    ("none", "None"),
                    ("slide", "Slide"),
                    ("fade", "Fade"),
                    ("follow", "Follows your fingers"),
                ]),
            ),
            FieldMeta::new(
                "shield",
                Section::Privacy,
                "Block ads and trackers",
                "The Shield stops requests to known ad and tracker sites before they load.",
                FieldKind::Bool,
            ),
            FieldMeta::new(
                "shield_paused_hosts",
                Section::Privacy,
                "Sites where the Shield is paused",
                "Nothing is blocked on these sites or their subdomains.",
                FieldKind::HostSet,
            ),
            FieldMeta::new(
                "popup_sites",
                Section::Privacy,
                "Sites that may open pop-ups",
                "These sites may open a tab without a click first. Pop-ups from any other site are blocked until you allow them.",
                FieldKind::HostSet,
            ),
            FieldMeta::new(
                "camera_sites",
                Section::Privacy,
                "Sites that may use the camera",
                "Added when you choose Allow on a site's question (\"Let sites ask for the camera and microphone\" must be on). Remove a site and it asks again.",
                FieldKind::HostSet,
            ),
            FieldMeta::new(
                "microphone_sites",
                Section::Privacy,
                "Sites that may use the microphone",
                "Added when you choose Allow on a site's question (\"Let sites ask for the camera and microphone\" must be on). Remove a site and it asks again.",
                FieldKind::HostSet,
            ),
            FieldMeta::new(
                "search_engine",
                Section::Search,
                "Search engine",
                "Where text typed in the address field is searched.",
                FieldKind::Choice(&[
                    ("duckduckgo", "DuckDuckGo"),
                    ("google", "Google"),
                    ("bing", "Bing"),
                    ("kagi", "Kagi"),
                    ("brave", "Brave"),
                    ("ecosia", "Ecosia"),
                    ("startpage", "Startpage"),
                ]),
            ),
            FieldMeta::new(
                "script_socket",
                Section::Advanced,
                "Script socket",
                "Opens a local socket so a tool such as emblem-bench can run Emblem's commands.",
                FieldKind::Bool,
            )
            .restart()
            .warns("Lets programs on this Mac drive Emblem."),
            FieldMeta::new(
                "agent_access",
                Section::Advanced,
                "Agent access",
                "Lets AI agents ask to use this profile. Each one is shown to you with what it wants, and you allow or deny it; a banner with Stop stays on every tab it touches.",
                FieldKind::Bool,
            )
            .restart()
            .warns("Agents you allow can read and act on the sites you are signed in to."),
            FieldMeta::new(
                "agent_confirm_builtin",
                Section::Advanced,
                "Touch ID for agent actions on bank, email and health sites",
                "When an agent you allowed wants to submit, pay, type a password or send data on a well-known bank, payment, email or health site, Allow once also asks for Touch ID or your password. The list is small on purpose; add your own sites to \"Always confirm agent actions with Touch ID on\".",
                FieldKind::Bool,
            ),
            FieldMeta::new(
                "agent_confirm_hosts",
                Section::Advanced,
                "Always confirm agent actions with Touch ID on",
                "On these sites and their subdomains, Allow once for an agent's action also asks for Touch ID or your password. Type a site name only, such as mybank.example.",
                FieldKind::HostSet,
            ),
            FieldMeta::new(
                "agent_full_access",
                Section::Advanced,
                "Offer Full access to agents",
                "Adds a Full access button when an agent asks to connect. One click, and it works on any site for hours without asking for each one. It still asks before it pays and before it types a password or a one-time code, and each bank, email and health site needs Touch ID the first time. The banner, Stop and Agent Activity stay.",
                FieldKind::Bool,
            )
            .warns("With Full access, a page that tricks the agent can make it send, delete or post as you without asking."),
        ];
        FIELDS
    }

    /// Every field of the page, settings first, then the flags.
    pub fn every_field() -> impl Iterator<Item = &'static FieldMeta> {
        Settings::fields().iter().chain(Flags::fields())
    }

    /// The field at `key`: a setting's name (`shield`) or a flag's path (`flags.easylist`).
    pub fn field(key: &str) -> Option<&'static FieldMeta> {
        Settings::every_field().find(|f| f.key == key)
    }
}

impl<'de> Deserialize<'de> for Settings {
    /// Asks for a map, so an array (which a derived struct would read field by field) is an
    /// error, and so is any other value that is not an object.
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct SettingsVisitor;

        impl<'de> Visitor<'de> for SettingsVisitor {
            type Value = Settings;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a settings object")
            }

            fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Settings, A::Error> {
                Stored::deserialize(MapAccessDeserializer::new(map)).map(Settings::from)
            }
        }

        deserializer.deserialize_map(SettingsVisitor)
    }
}

/// `Settings` as read from storage: every field is `None` when it is missing, unknown or the
/// wrong type, and `From` fills those from `Settings::default()`. A new `Settings` field that is
/// not added here and to `From` does not compile.
#[derive(Default, Deserialize)]
#[serde(default)]
struct Stored {
    #[serde(deserialize_with = "tolerant")]
    window_style: Option<WindowStyle>,
    #[serde(deserialize_with = "tolerant")]
    tint_strength: Option<TintStrength>,
    #[serde(deserialize_with = "tolerant")]
    tabs_position: Option<TabsPosition>,
    #[serde(deserialize_with = "tolerant")]
    sleep_after_ms: Option<u64>,
    #[serde(deserialize_with = "tolerant")]
    pressure_warning_ms: Option<u64>,
    #[serde(deserialize_with = "tolerant")]
    shield: Option<bool>,
    #[serde(deserialize_with = "tolerant")]
    shield_paused_hosts: Option<BTreeSet<String>>,
    #[serde(deserialize_with = "tolerant")]
    search_engine: Option<SearchEngine>,
    #[serde(deserialize_with = "tolerant")]
    script_socket: Option<bool>,
    agent_access: Option<bool>,
    #[serde(deserialize_with = "tolerant")]
    agent_confirm_builtin: Option<bool>,
    #[serde(deserialize_with = "tolerant")]
    agent_confirm_hosts: Option<BTreeSet<String>>,
    #[serde(deserialize_with = "tolerant")]
    agent_full_access: Option<bool>,
    #[serde(deserialize_with = "tolerant")]
    keep_awake_hosts: Option<BTreeSet<String>>,
    #[serde(deserialize_with = "tolerant")]
    space_motion: Option<SpaceMotion>,
    #[serde(deserialize_with = "tolerant")]
    popup_sites: Option<BTreeSet<String>>,
    #[serde(deserialize_with = "tolerant")]
    camera_sites: Option<BTreeSet<String>>,
    #[serde(deserialize_with = "tolerant")]
    microphone_sites: Option<BTreeSet<String>>,
    /// Read as the widest whole number there is, so a width past `u32` is clamped, not defaulted.
    #[serde(deserialize_with = "tolerant")]
    sidebar_width: Option<u64>,
    #[serde(deserialize_with = "tolerant")]
    welcome_shown: Option<bool>,
    #[serde(deserialize_with = "tolerant")]
    new_tab: Option<NewTabSettings>,
    #[serde(deserialize_with = "tolerant")]
    flags: Option<Flags>,
    #[serde(deserialize_with = "tolerant")]
    graduated: Option<BTreeSet<String>>,
}

impl From<Stored> for Settings {
    fn from(stored: Stored) -> Self {
        let default = Settings::default();
        Settings {
            window_style: stored.window_style.unwrap_or(default.window_style),
            tint_strength: stored.tint_strength.unwrap_or(default.tint_strength),
            tabs_position: stored.tabs_position.unwrap_or(default.tabs_position),
            sleep_after_ms: stored.sleep_after_ms.unwrap_or(default.sleep_after_ms),
            pressure_warning_ms: stored
                .pressure_warning_ms
                .unwrap_or(default.pressure_warning_ms),
            shield: stored.shield.unwrap_or(default.shield),
            shield_paused_hosts: stored
                .shield_paused_hosts
                .unwrap_or(default.shield_paused_hosts),
            search_engine: stored.search_engine.unwrap_or(default.search_engine),
            script_socket: stored.script_socket.unwrap_or(default.script_socket),
            agent_access: stored.agent_access.unwrap_or(default.agent_access),
            agent_confirm_builtin: stored
                .agent_confirm_builtin
                .unwrap_or(default.agent_confirm_builtin),
            agent_confirm_hosts: stored
                .agent_confirm_hosts
                .unwrap_or(default.agent_confirm_hosts),
            agent_full_access: stored
                .agent_full_access
                .unwrap_or(default.agent_full_access),
            keep_awake_hosts: stored.keep_awake_hosts.unwrap_or(default.keep_awake_hosts),
            space_motion: stored.space_motion.unwrap_or(default.space_motion),
            popup_sites: stored.popup_sites.unwrap_or(default.popup_sites),
            camera_sites: stored.camera_sites.unwrap_or(default.camera_sites),
            microphone_sites: stored.microphone_sites.unwrap_or(default.microphone_sites),
            sidebar_width: stored
                .sidebar_width
                .map_or(default.sidebar_width, clamp_sidebar_width),
            welcome_shown: stored.welcome_shown.unwrap_or(default.welcome_shown),
            new_tab: stored.new_tab.unwrap_or(default.new_tab).sanitized(),
            flags: stored.flags.unwrap_or(default.flags),
            graduated: stored.graduated.unwrap_or_default(),
        }
        .graduate()
    }
}

impl Settings {
    /// ADR-013: every graduated flag this profile has not had turned on yet is turned on now, once,
    /// and recorded in `graduated`; a flag already recorded keeps the person's choice.
    fn graduate(mut self) -> Settings {
        for name in crate::flags::GRADUATED {
            if self.graduated.insert((*name).to_owned()) {
                self.flags.graduate(name);
            }
        }
        self
    }
}

/// Reads `Some(value)`, or `None` when the stored value is not a valid `T` (an unknown enum
/// variant, the wrong JSON type). The bad value is skipped, not an error, so one field cannot
/// make the whole file unreadable.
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
    fn defaults_match_design() {
        let s = Settings::default();
        assert_eq!(s.tabs_position, TabsPosition::Left);
        assert_eq!(s.sleep_after_ms, 900_000);
        assert_eq!(s.pressure_warning_ms, 300_000);
        assert!(s.shield);
        assert!(s.shield_paused_hosts.is_empty());
        assert_eq!(s.search_engine, SearchEngine::DuckDuckGo);
        assert!(!s.script_socket);
        assert!(s.keep_awake_hosts.is_empty());
        assert!(s.popup_sites.is_empty());
        assert!(s.agent_confirm_builtin);
        assert!(s.agent_confirm_hosts.is_empty());
        assert!(!s.agent_full_access, "off until turned on (R6)");
    }

    /// ADR-015: Full access follows the Touch ID settings, says what still asks, and a bad stored
    /// value never turns it on.
    #[test]
    fn full_access_is_off_and_says_what_it_risks() {
        let keys: Vec<&str> = Settings::fields().iter().map(|f| f.key).collect();
        let at = |k: &str| keys.iter().position(|x| *x == k).unwrap();
        assert_eq!(at("agent_full_access"), at("agent_access") + 3);
        let f = Settings::field("agent_full_access").unwrap();
        assert_eq!((f.kind, f.section), (FieldKind::Bool, Section::Advanced));
        assert!(!f.needs_restart, "read at each ask");
        assert!(f.help.contains("still asks before it pays"), "{}", f.help);
        assert!(f.warning.is_some());
        for bad in [
            r#"{"agent_full_access":"yes"}"#,
            r#"{"agent_full_access":1}"#,
            "{}",
        ] {
            let s: Settings = serde_json::from_str(bad).unwrap();
            assert!(!s.agent_full_access, "{bad}");
        }
    }

    /// MCP 3e-ii: the two Touch ID settings sit under Agent access, the switch on by default (a
    /// safety layer on an opt-in feature), the list empty; a stored value is read tolerantly, and a
    /// bad one never turns the switch off.
    #[test]
    fn the_agent_touch_id_settings_follow_agent_access() {
        let keys: Vec<&str> = Settings::fields().iter().map(|f| f.key).collect();
        let at = |k: &str| keys.iter().position(|x| *x == k).unwrap();
        assert_eq!(at("agent_confirm_builtin"), at("agent_access") + 1);
        assert_eq!(at("agent_confirm_hosts"), at("agent_access") + 2);
        let b = Settings::field("agent_confirm_builtin").unwrap();
        assert_eq!((b.kind, b.section), (FieldKind::Bool, Section::Advanced));
        assert!(!b.needs_restart, "read at each ask");
        let h = Settings::field("agent_confirm_hosts").unwrap();
        assert_eq!((h.kind, h.section), (FieldKind::HostSet, Section::Advanced));
        assert!(h.help.contains("subdomains"), "{}", h.help);
        assert!(b.help.contains(h.label), "{}", b.help);
        let s: Settings = serde_json::from_str(
            r#"{"agent_confirm_builtin":false,"agent_confirm_hosts":["mybank.example"]}"#,
        )
        .unwrap();
        assert!(!s.agent_confirm_builtin);
        assert_eq!(
            s.agent_confirm_hosts,
            BTreeSet::from(["mybank.example".to_owned()])
        );
        let s: Settings = serde_json::from_str(
            r#"{"agent_confirm_builtin":"no","agent_confirm_hosts":7,"shield":false}"#,
        )
        .unwrap();
        assert!(s.agent_confirm_builtin, "a bad value keeps the default");
        assert!(s.agent_confirm_hosts.is_empty());
        assert!(!s.shield);
    }

    #[test]
    fn unknown_fields_are_ignored() {
        let s: Settings = serde_json::from_str(r#"{"future":1}"#).unwrap();
        assert_eq!(s, Settings::default());
    }

    #[test]
    fn empty_object_is_all_defaults() {
        let s: Settings = serde_json::from_str("{}").unwrap();
        assert_eq!(s, Settings::default());
    }

    #[test]
    fn a_missing_field_keeps_its_default_and_a_present_one_wins() {
        let s: Settings =
            serde_json::from_str(r#"{"shield":false,"sleep_after_ms":1000,"future":{"a":[1]}}"#)
                .unwrap();
        assert!(!s.shield);
        assert_eq!(s.sleep_after_ms, 1000);
        assert_eq!(s.pressure_warning_ms, 300_000);
        assert_eq!(s.search_engine, SearchEngine::DuckDuckGo);
    }

    #[test]
    fn unknown_enum_value_keeps_other_fields() {
        let s: Settings =
            serde_json::from_str(r#"{"search_engine":"yandex","shield":false}"#).unwrap();
        assert!(!s.shield);
        assert_eq!(s.search_engine, SearchEngine::DuckDuckGo);
    }

    #[test]
    fn unknown_enum_value_keeps_the_host_sets() {
        let s: Settings = serde_json::from_str(
            r#"{"search_engine":"yandex","shield":false,"shield_paused_hosts":["a.com"],
                "keep_awake_hosts":["meet.example"]}"#,
        )
        .unwrap();
        assert!(!s.shield);
        assert_eq!(s.shield_paused_hosts, BTreeSet::from(["a.com".to_owned()]));
        assert_eq!(
            s.keep_awake_hosts,
            BTreeSet::from(["meet.example".to_owned()])
        );
    }

    #[test]
    fn unknown_tabs_position_keeps_other_fields() {
        let s: Settings = serde_json::from_str(
            r#"{"tabs_position":"bottom","script_socket":true,"search_engine":"kagi"}"#,
        )
        .unwrap();
        assert_eq!(s.tabs_position, TabsPosition::Left);
        assert!(s.script_socket);
        assert_eq!(s.search_engine, SearchEngine::Kagi);
    }

    #[test]
    fn default_tabs_position_is_left() {
        // The sidebar is the window (P3c): a person who never chose gets the tabs down the left.
        assert_eq!(Settings::default().tabs_position, TabsPosition::Left);
    }

    #[test]
    fn stored_top_stays_top() {
        // A file written when the top strip was the default, or by a person who chose it.
        let s: Settings = serde_json::from_str(r#"{"tabs_position":"top"}"#).unwrap();
        assert_eq!(s.tabs_position, TabsPosition::Top);
        // The rest of the file is read as usual.
        let s: Settings =
            serde_json::from_str(r#"{"tabs_position":"top","shield":false}"#).unwrap();
        assert_eq!(s.tabs_position, TabsPosition::Top);
        assert!(!s.shield);
    }

    #[test]
    fn missing_key_is_left() {
        let s: Settings = serde_json::from_str(r#"{"shield":false}"#).unwrap();
        assert_eq!(s.tabs_position, TabsPosition::Left);
        let s: Settings = serde_json::from_str("{}").unwrap();
        assert_eq!(s.tabs_position, TabsPosition::Left);
    }

    #[test]
    fn wrong_json_type_falls_back_for_that_field_only() {
        // `shield` defaults to true, so this also shows the fallback is the field's own default.
        let s: Settings = serde_json::from_str(
            r#"{"shield":"yes","sleep_after_ms":"soon","pressure_warning_ms":1,
                "tabs_position":3,"search_engine":null,"keep_awake_hosts":["a.com"]}"#,
        )
        .unwrap();
        assert!(s.shield);
        assert_eq!(s.sleep_after_ms, 900_000);
        assert_eq!(s.pressure_warning_ms, 1);
        assert_eq!(s.tabs_position, TabsPosition::Left);
        assert_eq!(s.search_engine, SearchEngine::DuckDuckGo);
        assert_eq!(s.keep_awake_hosts, BTreeSet::from(["a.com".to_owned()]));
    }

    #[test]
    fn popup_sites_are_read_tolerantly() {
        let s: Settings =
            serde_json::from_str(r#"{"popup_sites":["a.com","b.org"],"shield":false}"#).unwrap();
        assert_eq!(
            s.popup_sites,
            BTreeSet::from(["a.com".to_owned(), "b.org".to_owned()])
        );
        // A wrong type keeps the default for this field only.
        let s: Settings =
            serde_json::from_str(r#"{"popup_sites":"a.com","shield":false}"#).unwrap();
        assert!(s.popup_sites.is_empty());
        assert!(!s.shield);
    }

    #[test]
    fn a_value_that_is_not_an_object_is_an_error() {
        // The store quarantines a record that is not an object, so none of these may load; in
        // particular an array must not be read field by field.
        for text in ["42", r#""top""#, "[]", "[1,2,3]", "[[],{}]", "null", "true"] {
            assert!(
                serde_json::from_str::<Settings>(text).is_err(),
                "{text} loaded as Settings"
            );
        }
        let err = serde_json::from_str::<Settings>("[1,2,3]").unwrap_err();
        assert!(err.to_string().contains("a settings object"), "{err}");
    }

    #[test]
    fn old_settings_files_read_with_welcome_shown_false() {
        assert!(!Settings::default().welcome_shown);
        // A file from before the Welcome page has no key: it reads as not shown, and the rest of
        // it is read as usual.
        for text in ["{}", r#"{"shield":false,"tabs_position":"top"}"#] {
            let s: Settings = serde_json::from_str(text).unwrap();
            assert!(!s.welcome_shown, "{text}");
        }
        let s: Settings = serde_json::from_str(r#"{"welcome_shown":true,"shield":false}"#).unwrap();
        assert!(s.welcome_shown);
        assert!(!s.shield);
        // A value of the wrong type is the default for this field only.
        let s: Settings =
            serde_json::from_str(r#"{"welcome_shown":"yes","shield":false}"#).unwrap();
        assert!(!s.welcome_shown);
        assert!(!s.shield);
    }

    #[test]
    fn old_settings_and_malformed_new_tab_load_tolerantly() {
        let old: Settings = serde_json::from_str(r#"{"shield":false}"#).unwrap();
        assert_eq!(old.new_tab, NewTabSettings::default());
        assert!(!old.shield);

        for bad in ["42", r#""bloom""#, "null", "true", "[]"] {
            let text = format!(r#"{{"new_tab":{bad},"shield":false}}"#);
            let s: Settings = serde_json::from_str(&text).unwrap();
            assert_eq!(s.new_tab, NewTabSettings::default(), "{bad}");
            assert!(!s.shield, "{bad}");
        }
    }

    #[test]
    fn sidebar_width_defaults_to_200() {
        assert_eq!(Settings::default().sidebar_width, 200);
        assert_eq!(Settings::default().sidebar_width, SIDEBAR_WIDTH_DEFAULT);
        assert!((SIDEBAR_WIDTH_MIN..=SIDEBAR_WIDTH_MAX).contains(&SIDEBAR_WIDTH_DEFAULT));
        // A file without the key gets it, and so does an empty one.
        for text in ["{}", r#"{"shield":false}"#] {
            let s: Settings = serde_json::from_str(text).unwrap();
            assert_eq!(s.sidebar_width, 200, "{text}");
        }
    }

    /// A width stored before the default moved (240, then 208) stays what it was: the default is for
    /// a file that has no width, not a migration of the people who have one. The range is as it
    /// was, 180 to 420.
    #[test]
    fn a_stored_240_stays_240() {
        assert_eq!((SIDEBAR_WIDTH_MIN, SIDEBAR_WIDTH_MAX), (180, 420));
        let old: Settings = serde_json::from_str(r#"{"sidebar_width":208}"#).unwrap();
        assert_eq!(old.sidebar_width, 208);
        let s: Settings = serde_json::from_str(r#"{"sidebar_width":240}"#).unwrap();
        assert_eq!(s.sidebar_width, 240);
        // And it survives a round trip through the file's own text.
        let again: Settings = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        assert_eq!(again.sidebar_width, 240);
        assert_ne!(SIDEBAR_WIDTH_DEFAULT, 240);
    }

    #[test]
    fn sidebar_width_clamps_on_read() {
        let read = |stored: &str| -> u32 {
            let text = format!(r#"{{"sidebar_width":{stored},"shield":false}}"#);
            let s: Settings = serde_json::from_str(&text).unwrap();
            // The other fields are still read.
            assert!(!s.shield, "{stored}");
            s.sidebar_width
        };
        // In range: as it is, the ends included.
        for (stored, width) in [
            ("180", 180),
            ("300", 300),
            ("420", 420),
            ("240", 240),
            ("208", 208),
        ] {
            assert_eq!(read(stored), width, "{stored}");
        }
        // A number outside it is pulled to the nearest end: a file edited by hand, or another
        // version's range, must not give the window a sliver or the whole screen.
        for (stored, width) in [
            ("50", 180),
            ("0", 180),
            ("179", 180),
            ("421", 420),
            ("9999", 420),
            ("5000000000", 420),
        ] {
            assert_eq!(read(stored), width, "{stored}");
        }
        // Anything that is not a whole number of points takes the default, not an end.
        for stored in [
            r#""wide""#,
            r#""300""#,
            "null",
            "true",
            "-5",
            "300.5",
            "[300]",
            r#"{"w":300}"#,
            // One past `u64::MAX`: serde_json reads it as a float, which is no whole number, so
            // it is the default and not the widest end (a choice, pinned here).
            "18446744073709551616",
        ] {
            assert_eq!(read(stored), 200, "{stored}");
        }
        // And the clamp is the one function the command uses too.
        assert_eq!(clamp_sidebar_width(0), SIDEBAR_WIDTH_MIN);
        assert_eq!(clamp_sidebar_width(u64::MAX), SIDEBAR_WIDTH_MAX);
        assert_eq!(clamp_sidebar_width(333), 333);
    }

    /// The settings the page has no control for, on purpose: the window writes each by direct
    /// manipulation, through its own command, which checks the value (`settings.set` does not know
    /// them: "there is no setting"). The page lists `Settings::fields()`, and a pixel width has no
    /// kind of control there (a stepper over a time is the nearest), so a field left out has to be
    /// named here, with its reason.
    const NOT_ON_THE_PAGE: &[&str] = &[
        // Dragged on the sidebar's edge (`window.setSidebarWidth`); double-click resets it.
        "sidebar_width",
        // The first-run marker: set by `page.open {page: "welcome"}` when the Welcome page opens,
        // never by a person (Emblem > Welcome… opens the page again whatever it says).
        "welcome_shown",
        // Customised directly on the new-tab page via its Atelier Drawer (`window.setNewTab`).
        "new_tab",
        // ADR-013: which graduated flags this profile has had turned on once; never set by hand.
        "graduated",
    ];

    #[test]
    fn a_setting_left_off_the_page_is_named_on_purpose() {
        let json = serde_json::to_value(Settings::default()).unwrap();
        for key in NOT_ON_THE_PAGE {
            assert!(json.get(key).is_some(), "{key} is no setting any more");
            assert!(Settings::field(key).is_none(), "{key} has a FieldMeta");
        }
        assert_eq!(
            NOT_ON_THE_PAGE.len(),
            NOT_ON_THE_PAGE.iter().collect::<BTreeSet<_>>().len()
        );
    }

    #[test]
    fn settings_round_trip_through_serde() {
        // Every field differs from its default, so a field `Stored` forgets to read fails here.
        let s = Settings {
            window_style: WindowStyle::Space,
            tint_strength: TintStrength::Strong,
            tabs_position: TabsPosition::Top,
            sleep_after_ms: 1,
            pressure_warning_ms: 2,
            shield: false,
            shield_paused_hosts: BTreeSet::from(["example.com".to_owned()]),
            search_engine: SearchEngine::Kagi,
            script_socket: true,
            agent_access: true,
            agent_confirm_builtin: false,
            agent_confirm_hosts: BTreeSet::from(["mybank.example".to_owned()]),
            agent_full_access: true,
            keep_awake_hosts: BTreeSet::from(["meet.example".to_owned()]),
            space_motion: SpaceMotion::Fade,
            popup_sites: BTreeSet::from(["popups.example".to_owned()]),
            camera_sites: BTreeSet::from(["meet.example".to_owned()]),
            microphone_sites: BTreeSet::from(["call.example".to_owned()]),
            sidebar_width: 300,
            welcome_shown: true,
            new_tab: NewTabSettings {
                canvas: crate::NewTabCanvas::Wallpaper,
                wallpaper_preset: crate::WallpaperPreset::Nordic,
                wallpaper_file: Some("custom-1.png".to_owned()),
                scrim: 45,
                tile_source: crate::TileSource::Pinned,
                show_titles: false,
                compact_tiles: true,
                pinned_shortcuts: vec![crate::NewTabShortcut {
                    label: "GitHub".to_owned(),
                    url: "https://github.com/".to_owned(),
                }],
                hidden_hosts: BTreeSet::from(["accounts.google.com".to_owned()]),
            },
            flags: Flags {
                search_suggest: true,
                bookmarks_bar: true,
                easylist: true,
                lite_tabs: true,
                float_on_leave: true,
                auto_update: true,
                sidebar_hides: true,
                spaces: true,
                web_inspector: true,
                tab_switching: true,
                passwords: true,
                site_permissions: true,
                split_view: true,
                several_windows: true,
            },
            graduated: crate::flags::GRADUATED.map(str::to_owned).into(),
        };
        let json = serde_json::to_string(&s).unwrap();
        let back: Settings = serde_json::from_str(&json).unwrap();
        assert_eq!(back, s);
    }

    #[test]
    fn schema_describes_settings_with_every_field_optional() {
        let schema = serde_json::to_value(schemars::schema_for!(Settings)).unwrap();
        let properties = schema["properties"].as_object().unwrap();
        let fields = serde_json::to_value(Settings::default()).unwrap();
        let fields = fields.as_object().unwrap();
        assert_eq!(properties.len(), fields.len());
        assert!(fields.keys().all(|k| properties.contains_key(k)));
        assert!(
            schema.get("required").is_none(),
            "every setting has a default"
        );
    }

    #[test]
    fn enums_use_lowercase_names_on_the_wire() {
        let json = serde_json::to_value(Settings::default()).unwrap();
        assert_eq!(json["tabs_position"], "left");
        assert_eq!(json["search_engine"], "duckduckgo");
        let top: TabsPosition = serde_json::from_str(r#""top""#).unwrap();
        assert_eq!(top, TabsPosition::Top);
        let left: TabsPosition = serde_json::from_str(r#""left""#).unwrap();
        assert_eq!(left, TabsPosition::Left);
    }

    #[test]
    fn flags_default_to_all_off_and_are_part_of_settings() {
        let s = Settings::default();
        assert_eq!(s.flags, Flags::default());
        let graduated = crate::flags::GRADUATED;
        for (name, get) in Flags::all() {
            assert_eq!(
                get(&s.flags),
                graduated.contains(name),
                "flag {name} must default to false (R6) unless it graduated (ADR-013)"
            );
        }
        // The Settings page is generated from the schema, so the flags must be in it.
        let schema = serde_json::to_value(schemars::schema_for!(Settings)).unwrap();
        assert!(schema["properties"].get("flags").is_some(), "{schema}");
        let json = serde_json::to_value(&s).unwrap();
        for (name, _) in Flags::all() {
            assert_eq!(json["flags"][*name], graduated.contains(name), "{name}");
        }
    }

    #[test]
    fn a_graduated_flag_is_turned_on_once_and_then_the_persons_choice_stands() {
        // ADR-013 (#83): a 0.1.4 profile stored `site_permissions: false` (usually never touched).
        let old: Settings =
            serde_json::from_str(r#"{"flags":{"site_permissions":false},"shield":true}"#).unwrap();
        assert!(old.flags.site_permissions, "turned on once");
        assert!(old.graduated.contains("site_permissions"));
        // The person turns it off: written back and read again, it stays off.
        let mut off = old.clone();
        off.flags.site_permissions = false;
        let again: Settings = serde_json::from_value(serde_json::to_value(&off).unwrap()).unwrap();
        assert!(!again.flags.site_permissions, "the person's choice stands");
        // A new profile and a profile with no flags at all have it on.
        assert!(Settings::default().flags.site_permissions);
        let bare: Settings = serde_json::from_str("{}").unwrap();
        assert!(bare.flags.site_permissions);
        // A broken `graduated` is read as empty: the flag is turned on once more, never off.
        let broken: Settings =
            serde_json::from_str(r#"{"flags":{"site_permissions":false},"graduated":7}"#).unwrap();
        assert!(broken.flags.site_permissions);
    }

    #[test]
    fn split_view_is_turned_on_once_and_the_earlier_graduate_is_left_alone() {
        // ADR-016: a 0.1.14 profile, whose person had turned the camera's switch off.
        let old: Settings = serde_json::from_str(
            r#"{"flags":{"site_permissions":false,"split_view":false},"graduated":["site_permissions"]}"#,
        )
        .unwrap();
        assert!(old.flags.split_view, "turned on once");
        assert!(!old.flags.site_permissions, "their choice from before");
        let mut off = old.clone();
        off.flags.split_view = false;
        let again: Settings = serde_json::from_value(serde_json::to_value(&off).unwrap()).unwrap();
        assert!(!again.flags.split_view, "the person's choice stands");
        assert_eq!(again, off);
    }

    #[test]
    fn a_stored_flag_is_read_and_the_others_stay_off() {
        let s: Settings = serde_json::from_str(
            r#"{"flags":{"easylist":true,"future_flag":true},"shield":false}"#,
        )
        .unwrap();
        assert!(s.flags.easylist);
        assert!(!s.flags.search_suggest && !s.flags.bookmarks_bar && !s.flags.lite_tabs);
        assert!(!s.shield);
    }

    #[test]
    fn a_flags_value_that_is_not_an_object_falls_back_to_the_default_flags() {
        // Not an error: the other fields are still read (only `Settings` itself must be an object).
        for bad in [
            "3",
            r#""on""#,
            "null",
            "true",
            "[true,true,true,true]",
            "[]",
        ] {
            let text = format!(r#"{{"flags":{bad},"shield":false,"search_engine":"kagi"}}"#);
            let s: Settings = serde_json::from_str(&text).unwrap();
            assert_eq!(s.flags, Flags::default(), "{bad}");
            assert!(!s.shield, "{bad}");
            assert_eq!(s.search_engine, SearchEngine::Kagi, "{bad}");
        }
    }

    #[test]
    fn a_bad_flag_value_falls_back_for_that_flag_only() {
        let s: Settings = serde_json::from_str(
            r#"{"flags":{"easylist":"yes","lite_tabs":true,"bookmarks_bar":7,"search_suggest":null}}"#,
        )
        .unwrap();
        assert!(!s.flags.easylist);
        assert!(s.flags.lite_tabs);
        assert!(!s.flags.bookmarks_bar);
        assert!(!s.flags.search_suggest);
    }

    #[test]
    fn settings_without_flags_load_with_default_flags() {
        let s: Settings = serde_json::from_str(r#"{"shield":false}"#).unwrap();
        assert_eq!(s.flags, Flags::default());
    }

    #[test]
    fn query_url_encodes() {
        assert_eq!(
            SearchEngine::DuckDuckGo.query_url("a b&c"),
            "https://duckduckgo.com/?q=a+b%26c"
        );
    }

    #[test]
    fn query_url_encodes_non_ascii_and_reserved_characters() {
        assert_eq!(
            SearchEngine::DuckDuckGo.query_url("café #1=2?"),
            "https://duckduckgo.com/?q=caf%C3%A9+%231%3D2%3F"
        );
        assert_eq!(
            SearchEngine::DuckDuckGo.query_url(""),
            "https://duckduckgo.com/?q="
        );
    }

    #[test]
    fn every_engine_has_its_own_search_url() {
        let cases = [
            (SearchEngine::DuckDuckGo, "https://duckduckgo.com/?q=x"),
            (SearchEngine::Google, "https://www.google.com/search?q=x"),
            (SearchEngine::Bing, "https://www.bing.com/search?q=x"),
            (SearchEngine::Kagi, "https://kagi.com/search?q=x"),
            (SearchEngine::Brave, "https://search.brave.com/search?q=x"),
            (SearchEngine::Ecosia, "https://www.ecosia.org/search?q=x"),
            (
                SearchEngine::Startpage,
                "https://www.startpage.com/do/search?q=x",
            ),
        ];
        for (engine, url) in cases {
            assert_eq!(engine.query_url("x"), url);
        }
    }

    // ---- the schema the Settings page is generated from ---------------------------------------

    use crate::fields::{FLAG_PREFIX, FieldKind, Section, Status};

    /// The path of a field's default value in the serialised `Settings`.
    fn default_at(path: &str) -> serde_json::Value {
        let json = serde_json::to_value(Settings::default()).unwrap();
        path.split('.')
            .try_fold(&json, |at, part| at.get(part))
            .cloned()
            .unwrap_or(serde_json::Value::Null)
    }

    #[test]
    fn every_setting_has_field_meta() {
        let json = serde_json::to_value(Settings::default()).unwrap();
        // Every top-level key but `flags` (a container: its keys are the flags), and every flag.
        let mut keys: BTreeSet<String> = json
            .as_object()
            .unwrap()
            .keys()
            .filter(|k| *k != "flags" && !NOT_ON_THE_PAGE.contains(&k.as_str()))
            .cloned()
            .collect();
        keys.extend(
            json["flags"]
                .as_object()
                .unwrap()
                .keys()
                .map(|k| format!("{FLAG_PREFIX}{k}")),
        );
        let listed: Vec<&str> = Settings::every_field().map(|f| f.key).collect();
        let listed_set: BTreeSet<String> = listed.iter().map(|k| (*k).to_owned()).collect();
        assert_eq!(listed.len(), listed_set.len(), "a key has two entries");
        assert_eq!(
            listed_set, keys,
            "a serialised setting has no FieldMeta, or a FieldMeta names no setting"
        );
        // The split between the two lists is the one the keys say.
        assert!(Settings::fields().iter().all(|f| !f.is_flag()));
        assert!(Flags::fields().iter().all(|f| f.is_flag()));
        assert!(Settings::fields().iter().all(|f| f.key != "flags"));
        // `field` finds each by its key, and nothing else.
        for f in Settings::every_field() {
            assert_eq!(Settings::field(f.key), Some(f));
        }
        assert_eq!(Settings::field("flags"), None);
        assert_eq!(Settings::field("nope"), None);
        assert_eq!(
            Settings::field("easylist"),
            None,
            "a flag's key has its prefix"
        );
    }

    #[test]
    fn every_field_has_its_words_and_a_section_with_a_heading() {
        let mut labels = BTreeSet::new();
        for f in Settings::every_field() {
            assert!(!f.label.trim().is_empty(), "{}", f.key);
            assert!(!f.help.trim().is_empty(), "{}", f.key);
            assert!(f.label.len() <= 60, "{}: a label is short", f.key);
            assert!(
                labels.insert(f.label),
                "{}: another field has this label",
                f.key
            );
            assert!(f.help.ends_with('.'), "{}: help is a sentence", f.key);
        }
        // No heading with nothing under it.
        for section in Section::ALL {
            assert!(
                Settings::every_field().any(|f| f.section == section),
                "{section:?} has no field"
            );
            assert!(!section.title().is_empty());
        }
    }

    #[test]
    fn each_kind_fits_the_value_its_default_serialises_to() {
        for f in Settings::every_field() {
            let value = default_at(f.key);
            match f.kind {
                FieldKind::Bool => assert!(value.is_boolean(), "{}: {value}", f.key),
                FieldKind::Choice(options) => {
                    assert!(options.len() >= 2, "{}", f.key);
                    let value = value.as_str().unwrap_or_default();
                    assert!(
                        options.iter().any(|(v, _)| *v == value),
                        "{}: {value}",
                        f.key
                    );
                    let mut seen = BTreeSet::new();
                    for (v, label) in options {
                        assert!(!label.is_empty() && seen.insert(*v), "{}: {v}", f.key);
                    }
                }
                FieldKind::Duration {
                    min_ms,
                    max_ms,
                    step_ms,
                } => {
                    let ms = value.as_u64().unwrap_or(u64::MAX);
                    assert!(min_ms < max_ms && step_ms > 0, "{}", f.key);
                    assert!((min_ms..=max_ms).contains(&ms), "{}: {ms}", f.key);
                }
                FieldKind::HostSet => {
                    assert!(value.as_array().is_some_and(Vec::is_empty), "{}", f.key);
                }
            }
            if f.is_flag() {
                assert_eq!(f.kind, FieldKind::Bool, "{}: a flag is a switch", f.key);
            }
        }
    }

    #[test]
    fn the_pickers_offer_every_variant_and_only_those() {
        // An exhaustive match: a new variant does not compile until it is listed here, and then
        // the picker test below fails until its choice list has it too.
        fn engine_value(e: SearchEngine) -> &'static str {
            match e {
                SearchEngine::DuckDuckGo => "duckduckgo",
                SearchEngine::Google => "google",
                SearchEngine::Bing => "bing",
                SearchEngine::Kagi => "kagi",
                SearchEngine::Brave => "brave",
                SearchEngine::Ecosia => "ecosia",
                SearchEngine::Startpage => "startpage",
            }
        }
        fn position_value(p: TabsPosition) -> &'static str {
            match p {
                TabsPosition::Top => "top",
                TabsPosition::Left => "left",
            }
        }
        let values = |key: &str| -> Vec<&'static str> {
            match Settings::field(key).map(|f| f.kind) {
                Some(FieldKind::Choice(options)) => options.iter().map(|(v, _)| *v).collect(),
                other => panic!("{key} is not a picker: {other:?}"),
            }
        };
        let engines = [
            SearchEngine::DuckDuckGo,
            SearchEngine::Google,
            SearchEngine::Bing,
            SearchEngine::Kagi,
            SearchEngine::Brave,
            SearchEngine::Ecosia,
            SearchEngine::Startpage,
        ];
        assert_eq!(
            values("search_engine"),
            engines.map(engine_value).to_vec(),
            "the picker lists the engines, in the order of the enum"
        );
        // And each listed value is one serde reads back as that variant.
        for e in engines {
            let back: SearchEngine = serde_json::from_value(engine_value(e).into()).unwrap();
            assert_eq!(back, e);
        }
        let positions = [TabsPosition::Top, TabsPosition::Left];
        assert_eq!(
            values("tabs_position"),
            positions.map(position_value).to_vec()
        );
        // The Spaces motion: the picker, the onboarding's chips (`SpaceMotion::ALL`) and the serde
        // names are one list.
        assert_eq!(
            values("space_motion"),
            SpaceMotion::ALL.map(SpaceMotion::value).to_vec()
        );
        for m in SpaceMotion::ALL {
            let back: SpaceMotion = serde_json::from_value(m.value().into()).unwrap();
            assert_eq!(back, m);
        }
        let Some(FieldKind::Choice(options)) = Settings::field("space_motion").map(|f| f.kind)
        else {
            panic!("space_motion is not a picker");
        };
        let labels: Vec<&str> = options.iter().map(|(_, l)| *l).collect();
        assert_eq!(labels, SpaceMotion::ALL.map(SpaceMotion::label).to_vec());
        for p in positions {
            let back: TabsPosition = serde_json::from_value(position_value(p).into()).unwrap();
            assert_eq!(back, p);
        }
    }

    /// Settings > Appearance: the pickers list the enums, by the serde names and the enums' labels.
    #[test]
    fn the_looks_pickers_are_the_enums() {
        let options = |key: &str| match Settings::field(key).map(|f| (f.kind, f.section)) {
            Some((FieldKind::Choice(options), Section::Appearance)) => options.to_vec(),
            other => panic!("{key} is not a picker of Appearance: {other:?}"),
        };
        assert_eq!(
            options("window_style"),
            WindowStyle::ALL.map(|s| (s.value(), s.label())).to_vec()
        );
        assert_eq!(
            options("tint_strength"),
            TintStrength::ALL.map(|s| (s.value(), s.label())).to_vec()
        );
        for s in WindowStyle::ALL {
            let back: WindowStyle = serde_json::from_value(s.value().into()).unwrap();
            assert_eq!(back, s);
        }
        for s in TintStrength::ALL {
            let back: TintStrength = serde_json::from_value(s.value().into()).unwrap();
            assert_eq!(back, s);
        }
        assert_eq!(Section::ALL[0], Section::Appearance, "the page's first");
    }

    /// The window looks as it did until the person picks a style, and an unknown or a wrong-typed
    /// value (a newer version's style) is the default without losing the rest of the file.
    #[test]
    fn the_look_is_classic_unless_told_otherwise_and_is_read_tolerantly() {
        let d = Settings::default();
        assert_eq!(
            (d.window_style, d.tint_strength),
            (WindowStyle::Classic, TintStrength::Medium)
        );
        for (text, style, strength) in [
            ("{}", WindowStyle::Classic, TintStrength::Medium),
            (
                r#"{"window_style":"space","tint_strength":"strong"}"#,
                WindowStyle::Space,
                TintStrength::Strong,
            ),
            (
                r#"{"window_style":"glass","tint_strength":"subtle"}"#,
                WindowStyle::Classic,
                TintStrength::Subtle,
            ),
            (
                r#"{"window_style":"soft","tint_strength":7}"#,
                WindowStyle::Soft,
                TintStrength::Medium,
            ),
        ] {
            let s: Settings = serde_json::from_str(text).unwrap();
            assert_eq!(
                (s.window_style, s.tint_strength),
                (style, strength),
                "{text}"
            );
        }
        let s: Settings =
            serde_json::from_str(r#"{"window_style":"glass","shield":false}"#).unwrap();
        assert!(!s.shield);
    }

    #[test]
    fn spaces_slide_unless_told_otherwise_and_a_stored_value_is_read_tolerantly() {
        assert_eq!(Settings::default().space_motion, SpaceMotion::Slide);
        for (text, want) in [
            (r#"{}"#, SpaceMotion::Slide),
            (r#"{"space_motion":"none"}"#, SpaceMotion::None),
            (r#"{"space_motion":"follow"}"#, SpaceMotion::Follow),
            // Unknown, or the wrong type: the default, and the rest of the file is still read.
            (r#"{"space_motion":"spin"}"#, SpaceMotion::Slide),
            (r#"{"space_motion":3}"#, SpaceMotion::Slide),
        ] {
            let s: Settings = serde_json::from_str(text).unwrap();
            assert_eq!(s.space_motion, want, "{text}");
        }
        let s: Settings =
            serde_json::from_str(r#"{"space_motion":"spin","shield":false}"#).unwrap();
        assert!(!s.shield);
    }

    #[test]
    fn script_socket_needs_restart_flag() {
        // R9: the socket is opened once, at launch, so a change is saved at once and takes effect
        // after a restart. The page says so, and says what turning it on lets happen.
        let f = Settings::field("script_socket").unwrap();
        assert!(f.needs_restart);
        assert_eq!(f.kind, FieldKind::Bool);
        assert_eq!(f.section, Section::Advanced);
        assert_eq!(f.status, Status::Available);
        assert_eq!(f.warning, Some("Lets programs on this Mac drive Emblem."));
        // Agent access (ADR-010) opens the same socket at launch, and says what allowing an agent
        // lets happen.
        let a = Settings::field("agent_access").unwrap();
        assert!(a.needs_restart);
        assert_eq!(a.kind, FieldKind::Bool);
        assert_eq!(a.section, Section::Advanced);
        assert_eq!(
            a.warning,
            Some("Agents you allow can read and act on the sites you are signed in to.")
        );
        assert!(
            !Settings::default().agent_access,
            "off until turned on (R6)"
        );
        // Nothing else is read only at launch but the sidebar flag (the sidebar starts folded
        // when a window opens), and no other field warns but Full access for agents (ADR-015).
        for other in
            Settings::every_field().filter(|o| o.key != "script_socket" && o.key != "agent_access")
        {
            assert_eq!(
                other.needs_restart,
                other.key == "flags.sidebar_hides",
                "{}",
                other.key
            );
            assert_eq!(
                other.warning.is_some(),
                other.key == "agent_full_access",
                "{}",
                other.key
            );
        }
    }

    #[test]
    fn only_features_that_are_not_built_are_marked_not_yet() {
        let not_yet: Vec<&str> = Settings::every_field()
            .filter(|f| f.status == Status::NotYet)
            .map(|f| f.key)
            .collect();
        assert_eq!(
            not_yet,
            ["flags.search_suggest", "flags.easylist", "flags.lite_tabs",]
        );
        for key in [
            "shield",
            "script_socket",
            "tabs_position",
            "search_engine",
            "flags.bookmarks_bar",
        ] {
            assert_eq!(
                Settings::field(key).unwrap().status,
                Status::Available,
                "{key}"
            );
        }
    }

    #[test]
    fn the_sleep_times_are_bounded_by_the_safety_rule() {
        // A background tab never sleeps sooner than a minute after its last use, and the memory
        // warning shortens the wait but never past that either (`settings.set` also keeps the
        // warning from being longer than the wait).
        let Some(FieldKind::Duration { min_ms, .. }) =
            Settings::field("sleep_after_ms").map(|f| f.kind)
        else {
            panic!("sleep_after_ms is not a duration");
        };
        assert_eq!(min_ms, 60_000);
        let Some(FieldKind::Duration { min_ms, .. }) =
            Settings::field("pressure_warning_ms").map(|f| f.kind)
        else {
            panic!("pressure_warning_ms is not a duration");
        };
        assert!(min_ms >= 60_000);
    }

    #[test]
    fn help_reads_right_when_a_search_leaves_one_row() {
        // The page can show a row alone (a search filters the rest away), so no help points at
        // another row by where it sits ("the time above"): it names the setting.
        for f in Settings::every_field() {
            let help = f.help.to_lowercase();
            for word in [" above", " below", "previous setting", "next setting"] {
                assert!(!help.contains(word), "{}: `{}`", f.key, f.help);
            }
        }
        // The low-memory wait names the one it is bounded by, by its label.
        let wait = Settings::field("sleep_after_ms").unwrap();
        let low = Settings::field("pressure_warning_ms").unwrap();
        assert!(low.help.contains(wait.label), "{}", low.help);
    }

    #[test]
    fn the_keep_awake_help_says_the_site_name_must_match_exactly() {
        // The lifecycle compares the whole host name, so `meet.example.com` does not keep
        // `www.meet.example.com` awake: the page must not suggest otherwise.
        let help = Settings::field("keep_awake_hosts").unwrap().help;
        assert!(help.contains("exact site name"), "{help}");
        assert!(help.contains("not its subdomains"), "{help}");
        // The Shield pause is the other way round: it covers subdomains, and says so.
        let paused = Settings::field("shield_paused_hosts").unwrap().help;
        assert!(paused.contains("subdomains"), "{paused}");
    }
}
