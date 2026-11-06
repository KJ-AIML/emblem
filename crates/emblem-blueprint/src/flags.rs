//! Feature flags. Every add-on has one, and every one defaults to off (R6).
//!
//! `Default` is derived, so a new flag is `false` unless someone writes code to make it `true`;
//! the `commands-complete` gate reads `Flags::all()` to check that none is on.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Reads one flag from a `Flags`.
pub type FlagGetter = fn(&Flags) -> bool;

/// One switch per add-on. Unknown names in stored data are ignored; missing ones are off.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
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
}

#[cfg(test)]
mod tests {
    use super::*;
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
}
