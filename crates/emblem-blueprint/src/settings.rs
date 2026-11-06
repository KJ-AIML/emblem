//! The settings schema and its defaults. The Settings page is generated from this schema
//! (ADR-001 F11), so a setting cannot exist without a switch.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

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

/// Everything the person can change. `#[serde(default)]` fills every missing field from
/// `Settings::default()`, so an older or partial file loads; unknown fields (a newer version's)
/// are ignored. Do not add `deny_unknown_fields`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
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
        }
    }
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
    fn settings_round_trip_through_serde() {
        let mut s = Settings {
            tabs_position: TabsPosition::Left,
            search_engine: SearchEngine::Kagi,
            script_socket: true,
            ..Settings::default()
        };
        s.shield_paused_hosts.insert("example.com".to_owned());
        s.keep_awake_hosts.insert("meet.example".to_owned());
        let json = serde_json::to_string(&s).unwrap();
        let back: Settings = serde_json::from_str(&json).unwrap();
        assert_eq!(back, s);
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
