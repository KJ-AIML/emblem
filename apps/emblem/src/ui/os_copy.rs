//! Per-OS wording and shortcut labels for shared UI text (parity `D-20`, closes `B-01`).
//!
//! Shared views (`notice`, `foot`, `window`, `space_forms`, `pages/*`) read their OS-specific
//! words and key labels from this one module so Windows never shows macOS glyphs (`⌘`, `⌥`, `⌃`,
//! `⇧`), "Finder", "macOS", "this Mac", "keychain", or "View > …", while macOS keeps its exact
//! wording verbatim. Both tables are always compiled and tested on both OSes.

use emblem_blueprint::FieldMeta;

/// True on Windows, false on macOS: the single OS branch for shared UI copy (parity `D-20`).
pub const IS_WINDOWS: bool = cfg!(windows);

/// Every piece of OS-specific shared copy in one table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OsCopy {
    /// Downloads page button for a finished file (`download.reveal`).
    pub reveal_download: &'static str,
    /// Notice when the profile chip is clicked while the sidebar is folded.
    pub chip_needs_sidebar: &'static str,
    /// Notice when a Space/Profile card is requested while tabs sit across the top.
    pub card_tabs_on_top: &'static str,
    /// Notice when a Space/Profile card is requested while the sidebar is folded.
    pub card_folded: &'static str,
    /// Notice when a Space/Profile card is requested while the sidebar is only peeking.
    pub card_peeking: &'static str,
    /// Notice when a reader URL is typed directly into the address field.
    pub reader_by_address: &'static str,
    /// Notice when `reader.toggle` is refused because the web engine has no isolated world (`G-13`).
    pub reader_not_on_os: &'static str,
    /// Notice after hiding an element on a page (`curtain.pick`).
    pub curtain_hidden: &'static str,
    /// Notice when `curtain.pick` is refused because host style sheets are unavailable.
    pub curtain_no_os: &'static str,
    /// Notice when `pip.toggle` is refused because Picture in Picture is unavailable on the OS.
    pub pip_no_os: &'static str,
    /// Notice when a newer Emblem requires a newer OS version.
    pub update_needs_os: &'static str,
    /// OS name inserted in `"A newer version needs <os> <min_os>."` on Settings.
    pub update_os_name: &'static str,
    /// Empty-state line on `emblem://hidden` when hiding is supported.
    pub hidden_empty: &'static str,
    /// Empty-state line on `emblem://hidden` when hiding is not available on this OS.
    pub hidden_unavailable: &'static str,
    /// Welcome page screen 1 lead line.
    pub welcome_hello_lead: &'static str,
    /// Welcome page screen 3 title.
    pub welcome_light_title: &'static str,
    /// Delete Space card detail for a signed-out space.
    pub delete_space_signed_out: &'static str,
    /// Delete Profile card detail.
    pub delete_profile: &'static str,
    /// Passwords page notice when passwords are not supported on this OS (`B-03`, `G-03`).
    pub passwords_not_on_os: &'static str,
    /// Settings row badge when a feature's capability is missing on this OS (`B-03`, `G-13`).
    pub settings_unavailable: &'static str,
    /// Search box submit hint on New Tab (`Return` on macOS, `Enter` on Windows, `D-20`).
    pub newtab_hint: &'static str,
}

impl OsCopy {
    /// macOS wording (re-uses the original Mac constants directly so they stay single-source-of-truth).
    pub const MAC: OsCopy = OsCopy {
        reveal_download: "Show in Finder",
        chip_needs_sidebar: super::foot::CHIP_NEEDS_SIDEBAR,
        card_tabs_on_top: "Spaces and profiles are in the sidebar. Choose View > Move Tabs to the Sidebar.",
        card_folded: "Spaces and profiles are in the sidebar. Show it with \u{2318}S.",
        card_peeking: "The sidebar is only peeking. Press \u{2318}S to keep it open, then try again.",
        reader_by_address: super::notice::READER_BY_ADDRESS,
        reader_not_on_os: "Reading mode is not available on this system.",
        curtain_hidden: super::notice::HIDDEN,
        curtain_no_os: "Can't hide that: this version of macOS cannot hide parts of a page.",
        pip_no_os: super::notice::PIP_NO_MACOS,
        update_needs_os: super::notice::UPDATE_NEEDS_MACOS,
        update_os_name: "macOS",
        hidden_empty: super::pages::hidden::EMPTY,
        hidden_unavailable: "Hiding parts of a page is not available on this version of macOS.",
        welcome_hello_lead: super::pages::welcome::copy::HELLO_LEAD,
        welcome_light_title: super::pages::welcome::copy::LIGHT,
        delete_space_signed_out: super::space_forms::DELETE_SIGNED_OUT,
        delete_profile: super::space_forms::DELETE_PROFILE,
        passwords_not_on_os: "Passwords are not available on this system.",
        settings_unavailable: "Not available on this system",
        newtab_hint: "Press Return to search or open an address",
    };

    /// Windows wording: PC shortcut names, Explorer, "this PC", and Windows-native menu labels.
    pub const WINDOWS: OsCopy = OsCopy {
        reveal_download: "Show in Explorer",
        chip_needs_sidebar: "Show the sidebar (Ctrl+S) to switch profiles.",
        card_tabs_on_top: "Spaces and profiles are in the sidebar. Choose Move Tabs to the Sidebar in the Emblem menu.",
        card_folded: "Spaces and profiles are in the sidebar. Show it with Ctrl+S.",
        card_peeking: "The sidebar is only peeking. Press Ctrl+S to keep it open, then try again.",
        reader_by_address: "A reading page opens from its page: press Ctrl+Shift+R.",
        reader_not_on_os: "Reading mode is not available on Windows yet.",
        curtain_hidden: "Hidden. Ctrl+Shift+U shows what you have hidden.",
        curtain_no_os: "Can't hide that: hiding parts of a page is not available on Windows yet.",
        pip_no_os: "Picture in picture is not available on this version of Windows.",
        update_needs_os: "A newer version of Emblem needs a newer version of Windows.",
        update_os_name: "Windows",
        hidden_empty: "Nothing is hidden. Press Ctrl+Shift+H on a page, then click what you want to hide.",
        hidden_unavailable: "Hiding parts of a page is not available on Windows yet.",
        welcome_hello_lead: "A small browser that sits lightly on your PC.",
        welcome_light_title: "Light on your PC, quiet about you",
        delete_space_signed_out: "Its tabs close, and its cookies and sign-ins are erased from this PC. History and bookmarks stay.",
        delete_profile: "Its spaces go with their tabs and pins, and its cookies, sign-ins, history and bookmarks are erased from this PC.",
        passwords_not_on_os: "Passwords are not available on Windows yet.",
        settings_unavailable: "Not available on Windows yet",
        newtab_hint: "Press Enter to search or open an address",
    };
}

/// The copy table for Windows (`pc == true`) or macOS (`pc == false`).
pub const fn for_pc(pc: bool) -> &'static OsCopy {
    if pc { &OsCopy::WINDOWS } else { &OsCopy::MAC }
}

/// The copy table for the OS this binary was built for.
#[cfg(test)]
pub const fn current() -> &'static OsCopy {
    for_pc(IS_WINDOWS)
}

/// Settings status line when a newer Emblem needs a newer OS (`NeedsNewerMacOs`).
/// On Windows, a 3-part build like `"10.0.19045"` is shown as `"A newer version needs Windows build 19045 or later."`.
pub fn update_needs_os_line(min_os: &str, pc: bool) -> String {
    if !pc {
        return format!(
            "A newer version needs {} {min_os}.",
            OsCopy::MAC.update_os_name
        );
    }
    if let Some(v) = emblem_domain::update::OsVersion::parse(min_os)
        && v.patch > 0
    {
        return format!("A newer version needs Windows build {} or later.", v.patch);
    }
    format!(
        "A newer version needs {} {min_os}.",
        OsCopy::WINDOWS.update_os_name
    )
}

/// The help line of Settings field `field` on macOS (`pc == false`) or Windows (`pc == true`).
/// Keeps `emblem-blueprint`'s Mac schema strings untouched while giving Windows native PC wording
/// (parity `D-20`, `B-01`).
pub fn field_help(field: &'static FieldMeta, pc: bool) -> &'static str {
    if !pc {
        return field.help;
    }
    match field.key {
        "tabs_position" => {
            "Where the tabs sit: down the left side of the window, in the sidebar with the address field (the default; Ctrl+S folds it away, and the window's left edge brings it back), or along the top."
        }
        "pressure_warning_ms" => {
            "While this PC is short of memory, unused tabs sleep after this long. It cannot be longer than \"Put unused tabs to sleep after\"."
        }
        "flags.sidebar_hides" => {
            "Open each window with the sidebar folded away. Press Ctrl+S to bring it back."
        }
        "flags.web_inspector" => {
            "Show the Web Inspector, the JavaScript Console and Inspect Element. Not in private tabs."
        }
        "flags.tab_switching" => {
            "Ctrl+K searches your open tabs. Ctrl+Tab goes back to the tab you used last; hold Ctrl and press Tab again to go further back."
        }
        "flags.passwords" => {
            "Offer to save sign-ins and offer saved accounts under sign-in fields (kept in Windows Credential Manager). While it is on, sites cannot offer passkeys or security keys in Emblem."
        }
        _ => field.help,
    }
}

/// The warning note of Settings field `field` on macOS (`pc == false`) or Windows (`pc == true`).
pub fn field_warning(field: &'static FieldMeta, pc: bool) -> Option<&'static str> {
    if !pc {
        return field.warning;
    }
    match field.key {
        "script_socket" => Some("Lets programs on this PC drive Emblem."),
        _ => field.warning,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use emblem_blueprint::Settings;

    const FORBIDDEN_ON_WINDOWS: &[&str] = &[
        "\u{2318}",
        "\u{2325}",
        "\u{2303}",
        "\u{21e7}",
        "Finder",
        "macOS",
        "this Mac",
        "your Mac",
        "the Mac",
        "keychain",
        "WebKit",
        "View menu",
        "View >",
    ];

    fn assert_no_mac_words(context: &str, text: &str) {
        for bad in FORBIDDEN_ON_WINDOWS {
            assert!(
                !text.contains(bad),
                "Windows copy for {context} contains Mac term {bad:?}: {text:?}"
            );
        }
    }

    /// Parity B-01 / D-20: every string in `OsCopy::WINDOWS` and every Windows-adapted Settings
    /// field help/warning is free of Mac glyphs and macOS terms.
    #[test]
    fn windows_copy_contains_no_mac_glyphs_or_macos_terms() {
        let w = &OsCopy::WINDOWS;
        for (name, text) in [
            ("reveal_download", w.reveal_download),
            ("chip_needs_sidebar", w.chip_needs_sidebar),
            ("card_tabs_on_top", w.card_tabs_on_top),
            ("card_folded", w.card_folded),
            ("card_peeking", w.card_peeking),
            ("reader_by_address", w.reader_by_address),
            ("reader_not_on_os", w.reader_not_on_os),
            ("curtain_hidden", w.curtain_hidden),
            ("curtain_no_os", w.curtain_no_os),
            ("pip_no_os", w.pip_no_os),
            ("update_needs_os", w.update_needs_os),
            ("update_os_name", w.update_os_name),
            ("hidden_empty", w.hidden_empty),
            ("hidden_unavailable", w.hidden_unavailable),
            ("welcome_hello_lead", w.welcome_hello_lead),
            ("welcome_light_title", w.welcome_light_title),
            ("delete_space_signed_out", w.delete_space_signed_out),
            ("delete_profile", w.delete_profile),
            ("passwords_not_on_os", w.passwords_not_on_os),
            ("settings_unavailable", w.settings_unavailable),
            ("newtab_hint", w.newtab_hint),
        ] {
            assert!(!text.is_empty(), "{name}");
            assert_no_mac_words(name, text);
        }

        for field in Settings::every_field() {
            assert_no_mac_words(field.key, field.label);
            assert_no_mac_words(field.key, field_help(field, true));
            if let Some(warning) = field_warning(field, true) {
                assert_no_mac_words(field.key, warning);
            }
            // Mac side keeps the blueprint's strings verbatim.
            assert_eq!(field_help(field, false), field.help);
            assert_eq!(field_warning(field, false), field.warning);
        }
    }

    #[test]
    fn current_selects_the_host_table() {
        assert_eq!(current(), for_pc(IS_WINDOWS));
        assert_eq!(for_pc(false).reveal_download, "Show in Finder");
        assert_eq!(for_pc(true).reveal_download, "Show in Explorer");
    }

    #[test]
    fn update_needs_os_wording_has_no_mac_words_on_windows() {
        let win_build = update_needs_os_line("10.0.19045", true);
        assert_eq!(
            win_build,
            "A newer version needs Windows build 19045 or later."
        );
        assert_no_mac_words("update_needs_os_line(win)", &win_build);
        assert_no_mac_words("update_needs_os(win)", for_pc(true).update_needs_os);
        assert_eq!(
            update_needs_os_line("14.0", false),
            "A newer version needs macOS 14.0."
        );
    }
}
