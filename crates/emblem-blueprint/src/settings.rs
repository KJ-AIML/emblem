//! The settings schema and its defaults. The Settings page is generated from this schema
//! (ADR-001 F11), so a setting cannot exist without a switch.

use crate::Flags;
use schemars::JsonSchema;
use serde::de::value::MapAccessDeserializer;
use serde::de::{IgnoredAny, MapAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};
use std::collections::BTreeSet;
use std::fmt;

/// Where the tab strip sits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum TabsPosition {
    Top,
    Left,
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
    /// Where the tab strip sits.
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
    /// Hosts whose tabs never sleep.
    pub keep_awake_hosts: BTreeSet<String>,
    /// Sites (registrable domains, `example.com`) whose pages may open a tab without a click or
    /// a key first (inv #9: the pop-up ledger). Added by "Always allow" (`popup.allowSite`).
    pub popup_sites: BTreeSet<String>,
    /// One switch per add-on, all off until turned on (R6). The Settings page lists them from
    /// the schema, so a flag cannot exist without its switch.
    pub flags: Flags,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            tabs_position: TabsPosition::Top,
            sleep_after_ms: 900_000,
            pressure_warning_ms: 300_000,
            shield: true,
            shield_paused_hosts: BTreeSet::new(),
            search_engine: SearchEngine::DuckDuckGo,
            script_socket: false,
            keep_awake_hosts: BTreeSet::new(),
            popup_sites: BTreeSet::new(),
            flags: Flags::default(),
        }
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
    #[serde(deserialize_with = "tolerant")]
    keep_awake_hosts: Option<BTreeSet<String>>,
    #[serde(deserialize_with = "tolerant")]
    popup_sites: Option<BTreeSet<String>>,
    #[serde(deserialize_with = "tolerant")]
    flags: Option<Flags>,
}

impl From<Stored> for Settings {
    fn from(stored: Stored) -> Self {
        let default = Settings::default();
        Settings {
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
            keep_awake_hosts: stored.keep_awake_hosts.unwrap_or(default.keep_awake_hosts),
            popup_sites: stored.popup_sites.unwrap_or(default.popup_sites),
            flags: stored.flags.unwrap_or(default.flags),
        }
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
        assert_eq!(s.tabs_position, TabsPosition::Top);
        assert_eq!(s.sleep_after_ms, 900_000);
        assert_eq!(s.pressure_warning_ms, 300_000);
        assert!(s.shield);
        assert!(s.shield_paused_hosts.is_empty());
        assert_eq!(s.search_engine, SearchEngine::DuckDuckGo);
        assert!(!s.script_socket);
        assert!(s.keep_awake_hosts.is_empty());
        assert!(s.popup_sites.is_empty());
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
        assert_eq!(s.tabs_position, TabsPosition::Top);
        assert!(s.script_socket);
        assert_eq!(s.search_engine, SearchEngine::Kagi);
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
        assert_eq!(s.tabs_position, TabsPosition::Top);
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
    fn settings_round_trip_through_serde() {
        // Every field differs from its default, so a field `Stored` forgets to read fails here.
        let s = Settings {
            tabs_position: TabsPosition::Left,
            sleep_after_ms: 1,
            pressure_warning_ms: 2,
            shield: false,
            shield_paused_hosts: BTreeSet::from(["example.com".to_owned()]),
            search_engine: SearchEngine::Kagi,
            script_socket: true,
            keep_awake_hosts: BTreeSet::from(["meet.example".to_owned()]),
            popup_sites: BTreeSet::from(["popups.example".to_owned()]),
            flags: Flags {
                search_suggest: true,
                bookmarks_bar: true,
                easylist: true,
                lite_tabs: true,
            },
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
        assert_eq!(json["tabs_position"], "top");
        assert_eq!(json["search_engine"], "duckduckgo");
        let left: TabsPosition = serde_json::from_str(r#""left""#).unwrap();
        assert_eq!(left, TabsPosition::Left);
    }

    #[test]
    fn flags_default_to_all_off_and_are_part_of_settings() {
        let s = Settings::default();
        assert_eq!(s.flags, Flags::default());
        for (name, get) in Flags::all() {
            assert!(!get(&s.flags), "flag {name} must default to false (R6)");
        }
        // The Settings page is generated from the schema, so the flags must be in it.
        let schema = serde_json::to_value(schemars::schema_for!(Settings)).unwrap();
        assert!(schema["properties"].get("flags").is_some(), "{schema}");
        let json = serde_json::to_value(&s).unwrap();
        for (name, _) in Flags::all() {
            assert_eq!(json["flags"][*name], false, "{name}");
        }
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
}
