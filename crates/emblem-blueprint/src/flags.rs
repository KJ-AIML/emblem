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
/// follows `from` and would describe `Stored`. `Default` is written by hand too: every flag is
/// `false` (R6) except the ones in `GRADUATED` (ADR-013), which are `true`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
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
    /// Float a playing video when you switch to another tab: the engine asks the tab you leave to
    /// start picture in picture (and only ever to start it). Off by default (R6, R7): with it off
    /// nothing floats unless you press ⇧⌘P.
    pub float_on_leave: bool,
    /// Download and stage a new version of Emblem as soon as a check finds one, without a click.
    /// It is still installed only the next time Emblem opens, never mid-session. Off by default
    /// (R6): with it off an update is offered in Settings and installed when the person says so.
    /// Has no effect in a build with no update feed (`updates::FEED_URL`).
    pub auto_update: bool,
    /// Open the window with the sidebar folded away (⌘S brings it back). Read once, when a window
    /// opens: it is where the session-only fold (`BrowserState::sidebar_folded`) starts, not a
    /// switch that folds an open window. Off by default (R6): with it off the sidebar is showing.
    pub sidebar_hides: bool,
    /// Spaces and profiles (P5): named sets of tabs switched from the foot of the sidebar, and
    /// separate sign-ins, history and bookmarks. One flag gates both. Off by default (R6): with it
    /// off the sidebar and the menus are as they were, the stored spaces and profiles stay on disk,
    /// and the space and profile commands answer `Unavailable`.
    pub spaces: bool,
    /// The Web Inspector, the JavaScript Console and Inspect Element (P3e): View menu items and
    /// ⌥⌘I, ⌥⌘J, ⌥⌘C, bound only while this is on. Uses a private part of WebKit, never for a
    /// private tab. Off by default (R6): with it off the keys reach the page.
    pub web_inspector: bool,
    /// Search Tabs (⌘K) and the recent-tab switcher (⌃Tab), P3e. Off by default (R6): with it off
    /// ⌘K reaches the page and ⌃Tab / ⌃⇧Tab are next and previous tab, as before.
    pub tab_switching: bool,
    /// Passwords (P4): offer to save a sign-in after it worked, and offer saved accounts under
    /// sign-in fields, kept in the Mac's keychain. Off by default (R6): with it off there is no
    /// forms script, no keychain call, and the vault commands answer `Unavailable`; the Passwords
    /// page shows only its switch. While it is on, the page-world passkey shim (P4 decision 21)
    /// hides WebAuthn from every site, so security keys used as a second factor are refused too
    /// (review M3, accepted as a limit the Settings text states).
    pub passwords: bool,
    /// Site permissions (#80): a page that asks for the camera or the microphone gets a question
    /// (**Allow** / **Don't allow**), and **Allow** is kept for that site
    /// (`Settings::camera_sites`, `microphone_sites`). With it off every such request is refused at
    /// once. **On by default** since 0.1.5 (#83, ADR-013: it graduated): the site may only ask, and
    /// nothing gets the device until the person presses Allow.
    pub site_permissions: bool,
    /// Split view (#28): two pages side by side in one window, Tabs > Split Current Page (⌥⌘N).
    /// **On by default** since 0.1.15 (ADR-016: it graduated). With it off there is no menu item and
    /// no key (the chords reach the page), and saved pairs are drawn as two plain tabs and kept; the
    /// split commands answer `Unavailable`.
    pub split_view: bool,
    /// Several windows (#29): File > New Window (⌘N), each window with its own tabs and its own
    /// current Space. Off by default (R6): with it off there is no menu item and no key (⌘N reaches
    /// the page), and a session with several windows opens the first and keeps the others as saved.
    pub several_windows: bool,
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

/// The flags that graduated (ADR-013): on by default, and turned on once in a profile that was
/// written before they graduated (`Settings::graduated` records it, so the person's later choice
/// stands). Every other flag is off until turned on (R6).
pub const GRADUATED: [&str; 2] = ["site_permissions", "split_view"];

impl Default for Flags {
    fn default() -> Self {
        Flags {
            search_suggest: false,
            bookmarks_bar: false,
            easylist: false,
            lite_tabs: false,
            float_on_leave: false,
            auto_update: false,
            sidebar_hides: false,
            spaces: false,
            web_inspector: false,
            tab_switching: false,
            passwords: false,
            site_permissions: true,
            split_view: true,
            several_windows: false,
        }
    }
}

impl Flags {
    /// Turns the graduated flag `name` on (ADR-013); any other name changes nothing.
    pub fn graduate(&mut self, name: &str) {
        match name {
            "site_permissions" => self.site_permissions = true,
            "split_view" => self.split_view = true,
            _ => {}
        }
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
    #[serde(deserialize_with = "flag")]
    float_on_leave: bool,
    #[serde(deserialize_with = "flag")]
    auto_update: bool,
    #[serde(deserialize_with = "flag")]
    sidebar_hides: bool,
    #[serde(deserialize_with = "flag")]
    spaces: bool,
    #[serde(deserialize_with = "flag")]
    web_inspector: bool,
    #[serde(deserialize_with = "flag")]
    tab_switching: bool,
    #[serde(deserialize_with = "flag")]
    passwords: bool,
    #[serde(deserialize_with = "flag")]
    site_permissions: bool,
    #[serde(deserialize_with = "flag")]
    split_view: bool,
    #[serde(deserialize_with = "flag")]
    several_windows: bool,
}

impl From<Stored> for Flags {
    fn from(stored: Stored) -> Self {
        Flags {
            search_suggest: stored.search_suggest,
            bookmarks_bar: stored.bookmarks_bar,
            easylist: stored.easylist,
            lite_tabs: stored.lite_tabs,
            float_on_leave: stored.float_on_leave,
            auto_update: stored.auto_update,
            sidebar_hides: stored.sidebar_hides,
            spaces: stored.spaces,
            web_inspector: stored.web_inspector,
            tab_switching: stored.tab_switching,
            passwords: stored.passwords,
            site_permissions: stored.site_permissions,
            split_view: stored.split_view,
            several_windows: stored.several_windows,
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

/// The Mac's Settings text for `flags.split_view` (plan decision 1). The PC words are in the
/// app's `os_copy::field_help` (D-20).
pub const SPLIT_VIEW_HELP: &str = "Show two pages side by side: Tabs > Split Current Page (⌥⌘N). Both pages stay live while they are on screen, so a split costs one more page in memory.";

/// The Mac's Settings text for `flags.several_windows`.
pub const SEVERAL_WINDOWS_HELP: &str = "File > New Window (⌘N) opens another window with tabs of its own. Drag a tab out of its window to move it. The page each window shows stays live, so a window costs one more page in memory.";

impl Flags {
    /// Every flag as `(name, getter)`, in field order. The name is the field name. A test below
    /// keeps this list in step with the struct.
    pub fn all() -> &'static [(&'static str, FlagGetter)] {
        const ALL: &[(&str, FlagGetter)] = &[
            ("search_suggest", |f| f.search_suggest),
            ("bookmarks_bar", |f| f.bookmarks_bar),
            ("easylist", |f| f.easylist),
            ("lite_tabs", |f| f.lite_tabs),
            ("float_on_leave", |f| f.float_on_leave),
            ("auto_update", |f| f.auto_update),
            ("sidebar_hides", |f| f.sidebar_hides),
            ("spaces", |f| f.spaces),
            ("web_inspector", |f| f.web_inspector),
            ("tab_switching", |f| f.tab_switching),
            ("passwords", |f| f.passwords),
            ("site_permissions", |f| f.site_permissions),
            ("split_view", |f| f.split_view),
            ("several_windows", |f| f.several_windows),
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
            FieldMeta::new(
                "flags.float_on_leave",
                Section::Tabs,
                "Float video when you leave the tab",
                "Keep a playing video in a small floating window when you switch to another tab.",
                FieldKind::Bool,
            ),
            FieldMeta::new(
                "flags.auto_update",
                Section::Updates,
                "Install updates automatically",
                "Download new versions of Emblem without asking; they are installed the next time you open Emblem.",
                FieldKind::Bool,
            ),
            FieldMeta::new(
                "flags.sidebar_hides",
                Section::Tabs,
                "Start with the sidebar folded",
                "Open each window with the sidebar folded away. Press ⌘S to bring it back.",
                FieldKind::Bool,
            )
            .restart(),
            FieldMeta::new(
                "flags.spaces",
                Section::Tabs,
                "Spaces and profiles",
                "Separate sets of tabs, and separate sign-ins, history and bookmarks.",
                FieldKind::Bool,
            ),
            FieldMeta::new(
                "flags.web_inspector",
                Section::Advanced,
                "Web Inspector",
                "Show the Web Inspector, the JavaScript Console and Inspect Element in the View menu (⌥⌘I, ⌥⌘J, ⌥⌘C). Uses a private part of WebKit; not in private tabs.",
                FieldKind::Bool,
            ),
            FieldMeta::new(
                "flags.tab_switching",
                Section::Tabs,
                "Search tabs and switch to the last tab",
                "⌘K searches your open tabs. ⌃Tab goes back to the tab you used last; hold ⌃ and press Tab again to go further back.",
                FieldKind::Bool,
            ),
            FieldMeta::new(
                "flags.passwords",
                Section::Privacy,
                "Passwords",
                "Offer to save sign-ins and offer saved accounts under sign-in fields (kept in your Mac's keychain). While it is on, sites cannot offer passkeys or security keys in Emblem.",
                FieldKind::Bool,
            ),
            FieldMeta::new(
                "flags.site_permissions",
                Section::Privacy,
                "Let sites ask for the camera and microphone",
                "A site that wants your camera or microphone (a video call) asks first; what you allow is kept for that site, under \"Sites that may use the camera\" and \"Sites that may use the microphone\". Off: every site is refused.",
                FieldKind::Bool,
            ),
            FieldMeta::new(
                "flags.split_view",
                Section::Tabs,
                "Split view",
                SPLIT_VIEW_HELP,
                FieldKind::Bool,
            ),
            FieldMeta::new(
                "flags.several_windows",
                Section::General,
                "Several windows",
                SEVERAL_WINDOWS_HELP,
                FieldKind::Bool,
            ),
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
    fn every_flag_defaults_off_but_the_graduated_ones() {
        let flags = Flags::default();
        assert!(!Flags::all().is_empty());
        for (name, get) in Flags::all() {
            assert_eq!(
                get(&flags),
                GRADUATED.contains(name),
                "flag {name} must default to false (R6) unless it graduated (ADR-013)"
            );
        }
        // Every graduated name is a flag, and `graduate` turns exactly it on.
        for name in GRADUATED {
            let (_, get) = Flags::all()
                .iter()
                .find(|(n, _)| n == &name)
                .expect("a graduated flag is a flag");
            let mut flags = Flags {
                site_permissions: false,
                split_view: false,
                ..Flags::default()
            };
            flags.graduate(name);
            assert!(get(&flags), "{name}");
            let on = Flags::all().iter().filter(|(_, get)| get(&flags)).count();
            assert_eq!(on, 1, "{name} and no other");
        }
    }

    #[test]
    fn float_on_leave_off_by_default() {
        // R6/R7: nothing floats by itself. The flag is off in a new profile, in the flags, in the
        // settings they are part of, and when what is stored is missing, mistyped or the whole
        // flags object is.
        assert!(!Flags::default().float_on_leave);
        assert!(!crate::Settings::default().flags.float_on_leave);
        assert!(
            Flags::all()
                .iter()
                .any(|(name, get)| *name == "float_on_leave" && !get(&Flags::default())),
            "float_on_leave is not in Flags::all()"
        );
        for stored in [
            r#"{}"#,
            r#"{"float_on_leave":"yes"}"#,
            r#"{"float_on_leave":1}"#,
            r#"{"float_on_leave":null}"#,
        ] {
            let flags: Flags = serde_json::from_str(stored).unwrap();
            assert!(!flags.float_on_leave, "{stored}");
        }
        let on: Flags = serde_json::from_str(r#"{"float_on_leave":true}"#).unwrap();
        assert!(on.float_on_leave);
        // It works, so its Settings switch is a real one (not "Not available yet"), in plain words.
        let field = Flags::fields()
            .iter()
            .find(|f| f.key == "flags.float_on_leave")
            .expect("a Settings field for float_on_leave");
        assert_eq!(field.kind, FieldKind::Bool);
        assert_eq!(field.status, crate::fields::Status::Available);
        assert_eq!(field.label, "Float video when you leave the tab");
        assert_eq!(
            field.help,
            "Keep a playing video in a small floating window when you switch to another tab."
        );
        assert_eq!(field.section, crate::fields::Section::Tabs);
    }

    #[test]
    fn auto_update_off_by_default() {
        // R6: nothing installs itself unless the person switched it on. Off in a new profile, in the
        // flags, in the settings, and when what is stored is missing, mistyped or an odd value.
        assert!(!Flags::default().auto_update);
        assert!(!crate::Settings::default().flags.auto_update);
        assert!(
            Flags::all()
                .iter()
                .any(|(name, get)| *name == "auto_update" && !get(&Flags::default())),
            "auto_update is not in Flags::all()"
        );
        for stored in [
            r#"{}"#,
            r#"{"auto_update":"yes"}"#,
            r#"{"auto_update":1}"#,
            r#"{"auto_update":null}"#,
            r#"{"auto_update":[true]}"#,
        ] {
            let flags: Flags = serde_json::from_str(stored).unwrap();
            assert!(!flags.auto_update, "{stored}");
        }
        let on: Flags = serde_json::from_str(r#"{"auto_update":true}"#).unwrap();
        assert!(on.auto_update);
        // A real Settings switch (not "Not available yet"), in the Updates section, in plain words.
        let field = Flags::fields()
            .iter()
            .find(|f| f.key == "flags.auto_update")
            .expect("a Settings field for auto_update");
        assert_eq!(field.kind, FieldKind::Bool);
        assert_eq!(field.status, crate::fields::Status::Available);
        assert_eq!(field.section, crate::fields::Section::Updates);
        assert_eq!(field.label, "Install updates automatically");
        assert!(field.help.ends_with('.'));
    }

    #[test]
    fn sidebar_hides_defaults_false() {
        // R6: a window opens with its sidebar showing unless the person asked for it folded. Off in
        // a new profile, in the flags, in the settings, and when what is stored is missing,
        // mistyped or an odd value.
        assert!(!Flags::default().sidebar_hides);
        assert!(!crate::Settings::default().flags.sidebar_hides);
        assert!(
            Flags::all()
                .iter()
                .any(|(name, get)| *name == "sidebar_hides" && !get(&Flags::default())),
            "sidebar_hides is not in Flags::all()"
        );
        for stored in [
            r#"{}"#,
            r#"{"sidebar_hides":"yes"}"#,
            r#"{"sidebar_hides":1}"#,
            r#"{"sidebar_hides":null}"#,
            r#"{"sidebar_hides":[true]}"#,
        ] {
            let flags: Flags = serde_json::from_str(stored).unwrap();
            assert!(!flags.sidebar_hides, "{stored}");
        }
        let on: Flags = serde_json::from_str(r#"{"sidebar_hides":true}"#).unwrap();
        assert!(on.sidebar_hides);
        // A real Settings switch (not "Not available yet"), among the tab settings, in plain words.
        let field = Flags::fields()
            .iter()
            .find(|f| f.key == "flags.sidebar_hides")
            .expect("a Settings field for sidebar_hides");
        assert_eq!(field.kind, FieldKind::Bool);
        assert_eq!(field.status, crate::fields::Status::Available);
        assert_eq!(field.section, crate::fields::Section::Tabs);
        assert_eq!(field.label, "Start with the sidebar folded");
        assert!(field.help.ends_with('.'));
        // Read when a window opens, not live: turning it on folds nothing that is open, so the page
        // says it takes effect after a restart (as it does for the script socket).
        assert!(field.needs_restart);
        assert_eq!(field.warning, None);
    }

    #[test]
    fn spaces_defaults_false() {
        // R6: spaces and profiles (P5) are off until the person turns them on, and with the flag off
        // the sidebar and the menus are what they were. Off in a new profile, in the flags, in the
        // settings, and when what is stored is missing, mistyped or an odd value.
        assert!(!Flags::default().spaces);
        assert!(!crate::Settings::default().flags.spaces);
        assert!(
            Flags::all()
                .iter()
                .any(|(name, get)| *name == "spaces" && !get(&Flags::default())),
            "spaces is not in Flags::all()"
        );
        for stored in [
            r#"{}"#,
            r#"{"spaces":"yes"}"#,
            r#"{"spaces":1}"#,
            r#"{"spaces":null}"#,
            r#"{"spaces":[true]}"#,
        ] {
            let flags: Flags = serde_json::from_str(stored).unwrap();
            assert!(!flags.spaces, "{stored}");
        }
        let on: Flags = serde_json::from_str(r#"{"spaces":true}"#).unwrap();
        assert!(on.spaces);
        // The one flag that gates two things (spaces and profiles), with the words the plan gives.
        let field = Flags::fields()
            .iter()
            .find(|f| f.key == "flags.spaces")
            .expect("a Settings field for spaces");
        assert_eq!(field.kind, FieldKind::Bool);
        assert_eq!(field.status, crate::fields::Status::Available);
        assert_eq!(field.section, crate::fields::Section::Tabs);
        assert_eq!(field.label, "Spaces and profiles");
        assert_eq!(
            field.help,
            "Separate sets of tabs, and separate sign-ins, history and bookmarks."
        );
        // It is read live (the sidebar and the menus follow it), so no restart.
        assert!(!field.needs_restart);
        assert_eq!(field.warning, None);
    }

    #[test]
    fn p3e_flags_default_off_read_tolerantly_and_have_their_fields() {
        // R6: the inspector and the tab switching keys are off until the person turns them on.
        let cases: [(&str, FlagGetter, Section, &str, &str); 2] = [
            (
                "web_inspector",
                |f| f.web_inspector,
                Section::Advanced,
                "Web Inspector",
                "Show the Web Inspector, the JavaScript Console and Inspect Element in the View menu (⌥⌘I, ⌥⌘J, ⌥⌘C). Uses a private part of WebKit; not in private tabs.",
            ),
            (
                "tab_switching",
                |f| f.tab_switching,
                Section::Tabs,
                "Search tabs and switch to the last tab",
                "⌘K searches your open tabs. ⌃Tab goes back to the tab you used last; hold ⌃ and press Tab again to go further back.",
            ),
        ];
        for (name, get, section, label, help) in cases {
            assert!(!get(&Flags::default()), "{name}");
            assert!(!get(&crate::Settings::default().flags), "{name}");
            assert!(Flags::all().iter().any(|(n, _)| *n == name), "{name}");
            for bad in [
                serde_json::json!({}),
                serde_json::json!({ name: "yes" }),
                serde_json::json!({ name: 1 }),
                serde_json::json!({ name: null }),
                serde_json::json!({ name: [true] }),
            ] {
                let flags: Flags = serde_json::from_value(bad.clone()).unwrap();
                assert!(!get(&flags), "{name}: {bad}");
            }
            let on: Flags = serde_json::from_value(serde_json::json!({ name: true })).unwrap();
            assert!(get(&on), "{name}");
            let key = format!("{FLAG_PREFIX}{name}");
            let field = Flags::fields()
                .iter()
                .find(|f| f.key == key)
                .expect("a Settings field");
            assert_eq!(field.kind, FieldKind::Bool);
            assert_eq!(field.status, crate::fields::Status::Available, "{name}");
            assert_eq!(field.section, section, "{name}");
            assert_eq!(field.label, label);
            assert_eq!(field.help, help);
            assert!(!field.needs_restart, "{name} is read live");
            assert_eq!(field.warning, None);
        }
    }

    #[test]
    fn passwords_defaults_false_with_its_settings_switch() {
        // R6: P4's passwords are off until the person turns them on: no script, no keychain call.
        assert!(!Flags::default().passwords);
        assert!(!crate::Settings::default().flags.passwords);
        assert!(Flags::all().iter().any(|(n, _)| *n == "passwords"));
        for bad in [
            r#"{}"#,
            r#"{"passwords":"yes"}"#,
            r#"{"passwords":1}"#,
            r#"{"passwords":null}"#,
        ] {
            let flags: Flags = serde_json::from_str(bad).unwrap();
            assert!(!flags.passwords, "{bad}");
        }
        let on: Flags = serde_json::from_str(r#"{"passwords":true}"#).unwrap();
        assert!(on.passwords);
        let field = Flags::fields()
            .iter()
            .find(|f| f.key == "flags.passwords")
            .expect("a Settings field for passwords");
        assert_eq!(field.kind, FieldKind::Bool);
        assert_eq!(field.status, crate::fields::Status::Available);
        assert_eq!(field.section, Section::Privacy);
        assert_eq!(field.label, "Passwords");
        assert_eq!(
            field.help,
            "Offer to save sign-ins and offer saved accounts under sign-in fields (kept in your Mac's keychain). While it is on, sites cannot offer passkeys or security keys in Emblem."
        );
        assert!(!field.needs_restart);
        assert_eq!(field.warning, None);
    }

    #[test]
    fn site_permissions_defaults_on_with_its_settings_switch() {
        // #83, ADR-013: it graduated, so a site may ask; nothing gets the device before Allow.
        assert!(Flags::default().site_permissions);
        assert!(crate::Settings::default().flags.site_permissions);
        for bad in [
            r#"{}"#,
            r#"{"site_permissions":"yes"}"#,
            r#"{"site_permissions":1}"#,
            r#"{"site_permissions":null}"#,
        ] {
            let flags: Flags = serde_json::from_str(bad).unwrap();
            assert!(!flags.site_permissions, "{bad}");
        }
        let on: Flags = serde_json::from_str(r#"{"site_permissions":true}"#).unwrap();
        assert!(on.site_permissions);
        let field = Flags::fields()
            .iter()
            .find(|f| f.key == "flags.site_permissions")
            .expect("a Settings field for site_permissions");
        assert_eq!(field.kind, FieldKind::Bool);
        assert_eq!(field.status, crate::fields::Status::Available);
        assert_eq!(field.section, Section::Privacy);
        assert!(!field.needs_restart);
    }

    #[test]
    fn split_view_defaults_on_with_its_settings_switch() {
        // ADR-016: it graduated. One tab looks as it did; a pair takes a drag, a key or a menu item.
        assert!(Flags::default().split_view);
        assert!(crate::Settings::default().flags.split_view);
        assert_eq!(Flags::all().len(), 14);
        for bad in [r#"{}"#, r#"{"split_view":"yes"}"#, r#"{"split_view":1}"#] {
            let flags: Flags = serde_json::from_str(bad).unwrap();
            assert!(!flags.split_view, "{bad}");
        }
        let on: Flags = serde_json::from_str(r#"{"split_view":true}"#).unwrap();
        assert!(on.split_view);
        let field = Flags::fields()
            .iter()
            .find(|f| f.key == "flags.split_view")
            .expect("a Settings field for split view");
        assert_eq!(field.kind, FieldKind::Bool);
        assert_eq!(field.status, crate::fields::Status::Available);
        assert_eq!(field.section, Section::Tabs);
        assert_eq!(field.label, "Split view");
        assert_eq!(field.help, SPLIT_VIEW_HELP);
        assert!(field.help.contains("(⌥⌘N)"));
        assert!(!field.needs_restart);
        assert_eq!(field.warning, None);
    }

    #[test]
    fn several_windows_defaults_false_with_its_settings_row() {
        // R6: one window until the person asks for more.
        assert!(!Flags::default().several_windows);
        assert_eq!(
            Flags::all().last().map(|(n, _)| *n),
            Some("several_windows")
        );
        let on: Flags = serde_json::from_str(r#"{"several_windows":true}"#).unwrap();
        assert!(on.several_windows);
        let field = Flags::fields()
            .iter()
            .find(|f| f.key == "flags.several_windows")
            .expect("a Settings field for several windows");
        assert_eq!(field.section, Section::General);
        assert!(field.help.contains("(⌘N)"));
        assert!(!field.needs_restart);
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
        // A stored flags object reads a missing flag as off, graduated ones too: turning those on
        // once is `Settings`' job (ADR-013, `Settings::graduated`).
        let all_off = Flags {
            site_permissions: false,
            split_view: false,
            ..Flags::default()
        };
        let flags: Flags = serde_json::from_str(r#"{"future":true}"#).unwrap();
        assert_eq!(flags, all_off);
        let flags: Flags = serde_json::from_str("{}").unwrap();
        assert_eq!(flags, all_off);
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
            // The one flag read at launch only is `sidebar_hides`: its page row says "restart".
            assert_eq!(f.needs_restart, f.key == "flags.sidebar_hides", "{}", f.key);
            assert!(f.warning.is_none(), "{}", f.key);
        }
    }
}
