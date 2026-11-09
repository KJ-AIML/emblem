//! Feature flags. Every add-on has one, and every one defaults to off (R6).
//!
//! `Default` is derived, so a new flag is `false` unless someone writes code to make it `true`;
//! the `commands-complete` gate reads `Flags::all()` to check that none is on.

use std::fmt;

use crate::fields::{FieldKind, FieldMeta, Section};
use schemars::JsonSchema;
use serde::de::value::MapAccessDeserializer;
use serde::de::{IgnoredAny, MapAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};

/// Reads one flag from a `Flags`.
pub type FlagGetter = fn(&Flags) -> bool;

/// One switch per add-on. Reading is forgiving, because the stored data may come from another
/// version of Emblem: a name this version does not know is ignored, a missing flag is off, and a
/// flag whose value is not a bool (`"yes"`, `1`, `null`) is off too, without spoiling the others.
/// Only a value that is not a JSON object is an error (a number, a string, `null`, an array);
/// `Settings` turns that into `Flags::default()`.
///
/// `Deserialize` is written by hand, not derived with `#[serde(from)]`, because `JsonSchema`
/// follows `from` and would describe `Stored`. `Default` is derived, so a new flag is `false`
/// unless someone writes code to make it `true`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, JsonSchema)]
#[serde(default)]
pub struct Flags {
    /// Search suggestions in the field.
    pub search_suggest: bool,
    /// The bookmarks bar under the toolbar.
    pub bookmarks_bar: bool,
    /// The EasyList content-blocking rules.
    pub easylist: bool,
    /// The lite tab style.
    pub lite_tabs: bool,
}

impl<'de> Deserialize<'de> for Flags {
    /// Asks for a map, so an array (which a derived struct would read field by field) is an
    /// error, and so is any other value that is not an object.
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct FlagsVisitor;

        impl<'de> Visitor<'de> for FlagsVisitor {
            type Value = Flags;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a flags object")
            }

            fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Flags, A::Error> {
                Stored::deserialize(MapAccessDeserializer::new(map)).map(Flags::from)
            }
        }

        deserializer.deserialize_map(FlagsVisitor)
    }
}

/// `Flags` as read from storage: a flag that is missing or not a bool is off. A new `Flags`
/// field that is not added here and to `From` does not compile (and the tests of `Flags::all()`
/// check that every flag is read tolerantly).
#[derive(Default, Deserialize)]
#[serde(default)]
struct Stored {
    #[serde(deserialize_with = "flag")]
    search_suggest: bool,
    #[serde(deserialize_with = "flag")]
    bookmarks_bar: bool,
    #[serde(deserialize_with = "flag")]
    easylist: bool,
    #[serde(deserialize_with = "flag")]
    lite_tabs: bool,
}

impl From<Stored> for Flags {
    fn from(stored: Stored) -> Self {
        Flags {
            search_suggest: stored.search_suggest,
            bookmarks_bar: stored.bookmarks_bar,
            easylist: stored.easylist,
            lite_tabs: stored.lite_tabs,
        }
    }
}

/// Reads a bool, or `false` for any other value (R6: when in doubt a flag is off).
fn flag<'de, D: Deserializer<'de>>(deserializer: D) -> Result<bool, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Lenient {
        Known(bool),
        Unknown(IgnoredAny),
    }
    Ok(matches!(
        Lenient::deserialize(deserializer)?,
        Lenient::Known(true)
    ))
}

impl Flags {
    /// Every flag as `(name, getter)`, in field order. The name is the field name. A test below
    /// keeps this list in step with the struct.
    pub fn all() -> &'static [(&'static str, FlagGetter)] {
        const ALL: &[(&str, FlagGetter)] = &[
            ("search_suggest", |f| f.search_suggest),
            ("bookmarks_bar", |f| f.bookmarks_bar),
            ("easylist", |f| f.easylist),
            ("lite_tabs", |f| f.lite_tabs),
        ];
        ALL
    }

    /// What the Settings page shows of each flag, in field order: a switch for each (R6). A test
    /// ties this list to the struct, and the `commands-complete` gate to `all()`, so a flag that
    /// has no entry here fails both.
    pub fn fields() -> &'static [FieldMeta] {
        const FIELDS: &[FieldMeta] = &[
            FieldMeta::new(
                "flags.search_suggest",
                Section::Search,
                "Search suggestions",
                "Suggest searches as you type in the address field.",
                FieldKind::Bool,
            )
            .not_yet(),
            FieldMeta::new(
                "flags.bookmarks_bar",
                Section::General,
                "Bookmarks bar",
                "Show the Bookmarks Bar folder in a strip under the toolbar.",
                FieldKind::Bool,
            ),
            FieldMeta::new(
                "flags.easylist",
                Section::Privacy,
                "EasyList rules",
                "Block more ads with the EasyList filter lists.",
                FieldKind::Bool,
            )
            .not_yet(),
            FieldMeta::new(
                "flags.lite_tabs",
                Section::Tabs,
                "Lite tab style",
                "Draw the tab row with less chrome.",
                FieldKind::Bool,
            )
            .not_yet(),
        ];
        FIELDS
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fields::{FLAG_PREFIX, FieldKind};
    use std::collections::BTreeSet;

    #[test]
    fn every_flag_defaults_off() {
        let flags = Flags::default();
        assert!(!Flags::all().is_empty());
        for (name, get) in Flags::all() {
            assert!(!get(&flags), "flag {name} must default to false (R6)");
        }
    }

    #[test]
    fn all_lists_every_flag_once_under_its_field_name() {
        let json = serde_json::to_value(Flags::default()).unwrap();
        let fields: BTreeSet<&str> = json
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        let listed: BTreeSet<&str> = Flags::all().iter().map(|(name, _)| *name).collect();
        assert_eq!(listed.len(), Flags::all().len(), "a flag is listed twice");
        assert_eq!(listed, fields);
    }

    #[test]
    fn a_bad_value_turns_that_flag_off_and_leaves_the_others() {
        // Every flag, so a new one that is not read tolerantly fails here.
        for (name, get) in Flags::all() {
            for bad in [
                serde_json::json!("yes"),
                serde_json::json!(1),
                serde_json::json!(null),
                serde_json::json!([true]),
                serde_json::json!({"on": true}),
            ] {
                let flags: Flags =
                    serde_json::from_value(serde_json::json!({ *name: bad })).unwrap();
                assert!(!get(&flags), "{name}: {bad}");
            }
            // A bad value next to a good one: the good one is still read.
            let other = Flags::all().iter().find(|(n, _)| n != name).unwrap();
            let flags: Flags =
                serde_json::from_value(serde_json::json!({ *name: "x", other.0: true })).unwrap();
            assert!(!get(&flags), "{name}");
            assert!((other.1)(&flags), "{} lost next to a bad {name}", other.0);
        }
    }

    #[test]
    fn unknown_names_are_ignored_and_missing_ones_are_off() {
        let flags: Flags = serde_json::from_str(r#"{"future":true}"#).unwrap();
        assert_eq!(flags, Flags::default());
        let flags: Flags = serde_json::from_str("{}").unwrap();
        assert_eq!(flags, Flags::default());
    }

    #[test]
    fn a_value_that_is_not_an_object_is_an_error() {
        // `Settings` turns it into the default flags; read on its own, it is refused (an array
        // must not be read field by field).
        for text in ["3", r#""on""#, "null", "[]", "[true,true,true,true]"] {
            assert!(serde_json::from_str::<Flags>(text).is_err(), "{text}");
        }
    }

    #[test]
    fn flags_round_trip_through_serde() {
        let all_on: Flags = serde_json::from_value(serde_json::Value::Object(
            Flags::all()
                .iter()
                .map(|(n, _)| ((*n).to_owned(), serde_json::Value::Bool(true)))
                .collect(),
        ))
        .unwrap();
        assert!(Flags::all().iter().all(|(_, get)| get(&all_on)));
        let back: Flags = serde_json::from_str(&serde_json::to_string(&all_on).unwrap()).unwrap();
        assert_eq!(back, all_on);
    }

    #[test]
    fn each_getter_reads_its_own_flag() {
        for (name, get) in Flags::all() {
            let only_this: Flags =
                serde_json::from_value(serde_json::json!({ *name: true })).unwrap();
            assert!(get(&only_this), "getter for {name} does not read {name}");
            for (other, get_other) in Flags::all().iter().filter(|(n, _)| n != name) {
                assert!(!get_other(&only_this), "getter for {other} reads {name}");
            }
        }
    }

    #[test]
    fn every_flag_has_a_field_with_a_switch() {
        // The Settings page shows one switch per flag (R6): `fields()` has one entry for each
        // flag of `all()`, under `flags.<name>`, in the same order, as a bool.
        let keys: Vec<String> = Flags::all()
            .iter()
            .map(|(name, _)| format!("{FLAG_PREFIX}{name}"))
            .collect();
        let listed: Vec<&str> = Flags::fields().iter().map(|f| f.key).collect();
        assert_eq!(
            listed, keys,
            "a flag has no FieldMeta, or one names no flag"
        );
        for f in Flags::fields() {
            assert_eq!(f.kind, FieldKind::Bool, "{}", f.key);
            assert!(!f.label.trim().is_empty(), "{}", f.key);
            assert!(!f.help.trim().is_empty(), "{}", f.key);
            assert!(!f.needs_restart && f.warning.is_none(), "{}", f.key);
        }
    }
}
