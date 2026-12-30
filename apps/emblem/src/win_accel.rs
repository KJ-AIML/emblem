//! Translates Win32 virtual-key shortcuts captured inside WebView2 (`AcceleratorKeyPressed`)
//! into Emblem's PC keymap actions (P7 W1, Plan Decision 8).
//!
//! Pure and platform-independent so unit tests run on every OS. Page-editing chords (`Ctrl+C`,
//! `Ctrl+V`, `Ctrl+X`, `Ctrl+A`, `Ctrl+Z`, `Ctrl+Shift+Z`) are deliberately never intercepted so
//! WebView2 handles editing inside web pages natively.

use emblem_blueprint::{Flags, Keymap, SystemAction, WindowAction};

use crate::app::silent_without_spaces;

/// One Windows-only shortcut added beyond the translated `Keymap::for_pc()` (D-06, B-04).
/// Shared by both GPUI's key bindings (`app.rs`) and WebView2's accelerator bridge (`win_accel.rs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExtraBinding {
    pub accel: &'static str,
    pub id: &'static str,
    pub params: Option<&'static str>,
}

/// Standard Windows browser extras beyond `Keymap::for_pc()` (one source of truth for GPUI and
/// WebView2).
pub const WINDOWS_EXTRAS: [ExtraBinding; 4] = [
    ExtraBinding {
        accel: "f5",
        id: "tab.reload",
        params: None,
    },
    ExtraBinding {
        accel: "ctrl-f5",
        id: "tab.reload",
        params: Some(r#"{"fromOrigin":true}"#),
    },
    ExtraBinding {
        accel: "alt-left",
        id: "tab.back",
        params: None,
    },
    ExtraBinding {
        accel: "alt-right",
        id: "tab.forward",
        params: None,
    },
];

/// What a matched WebView2 accelerator runs on the main thread.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccelAction {
    /// An engine command from `Keymap::for_pc` (e.g. `Ctrl+L` -> `field.focus`).
    Command {
        id: &'static str,
        params: Option<&'static str>,
    },
    /// A window-only action from `Keymap::for_pc` (e.g. `Ctrl+F` -> `FindOpen`).
    Window(WindowAction),
    /// Quit / close window (`Ctrl+Shift+Q`, `Ctrl+Shift+W`).
    Quit,
}

/// Converts a Win32 virtual-key code and modifier state into the canonical lowercase accelerator
/// string used by `emblem_blueprint::Keymap` (`ctrl`, `alt`, `shift`, then the key).
///
/// Returns `None` for plain typing keys or keys outside the browser-shortcut set so WebView2 keeps
/// them untouched.
pub fn vk_to_accel(vk: u32, ctrl: bool, alt: bool, shift: bool) -> Option<String> {
    let key = vk_name(vk, shift)?;
    // Never intercept unmodified keys except `F5` (reload) and `F9` (the reader on a PC, Edge's
    // key: `Keymap::for_pc`).
    if !ctrl && !alt && !matches!(key, "f5" | "f9") {
        return None;
    }
    let mut out = String::with_capacity(24);
    if ctrl {
        out.push_str("ctrl-");
    }
    if alt {
        out.push_str("alt-");
    }
    if shift && key != "+" {
        out.push_str("shift-");
    }
    out.push_str(key);
    Some(out)
}

/// Win32 virtual-key codes that can appear in Emblem's PC shortcuts.
fn vk_name(vk: u32, shift: bool) -> Option<&'static str> {
    match vk {
        0x08 => Some("backspace"),
        0x09 => Some("tab"),
        0x25 => Some("left"),
        0x27 => Some("right"),
        0x30 => Some("0"),
        0x31 => Some("1"),
        0x32 => Some("2"),
        0x33 => Some("3"),
        0x34 => Some("4"),
        0x35 => Some("5"),
        0x36 => Some("6"),
        0x37 => Some("7"),
        0x38 => Some("8"),
        0x39 => Some("9"),
        0x41 => Some("a"),
        0x42 => Some("b"),
        0x43 => Some("c"),
        0x44 => Some("d"),
        0x45 => Some("e"),
        0x46 => Some("f"),
        0x47 => Some("g"),
        0x48 => Some("h"),
        0x49 => Some("i"),
        0x4A => Some("j"),
        0x4B => Some("k"),
        0x4C => Some("l"),
        0x4D => Some("m"),
        0x4E => Some("n"),
        0x4F => Some("o"),
        0x50 => Some("p"),
        0x51 => Some("q"),
        0x52 => Some("r"),
        0x53 => Some("s"),
        0x54 => Some("t"),
        0x55 => Some("u"),
        0x56 => Some("v"),
        0x57 => Some("w"),
        0x58 => Some("x"),
        0x59 => Some("y"),
        0x5A => Some("z"),
        0x74 => Some("f5"),
        0x78 => Some("f9"),
        // `VK_OEM_PLUS` (`=` unshifted, `+` shifted)
        0xBB => Some(if shift { "+" } else { "=" }),
        // `VK_OEM_COMMA`, `VK_OEM_MINUS`, `VK_OEM_PERIOD`
        0xBC => Some(","),
        0xBD => Some("-"),
        0xBE => Some("."),
        // `VK_OEM_4` (`[`), `VK_OEM_6` (`]`)
        0xDB => Some("["),
        0xDD => Some("]"),
        _ => None,
    }
}

/// The digit and punctuation keys of `vk_name`: what they type depends on the keyboard layout
/// (a letter key is named by its Latin letter in every layout, and the rest have no character).
const LAYOUT_KEYS: [u32; 16] = [
    0x30, 0x31, 0x32, 0x33, 0x34, 0x35, 0x36, 0x37, 0x38, 0x39, 0xBB, 0xBC, 0xBD, 0xBE, 0xDB, 0xDD,
];

/// `accel` as GPUI must be given it in the current keyboard layout (#76): a shortcut belongs to
/// a key, but GPUI on Windows names a key by the character it types, so with the Thai layout
/// `alt-1` is `alt-ๅ`, and `ctrl--` left as it is would be Ctrl+3 (that key types `-`).
///
/// `name(vk, shift)` is what the key types there. With Shift GPUI gives the shifted character and
/// no `shift`, so `ctrl-shift-[` is `ctrl-{` on a US keyboard. An accelerator on any other key, or
/// on one that types nothing, comes back as it is.
pub fn in_layout(accel: &str, name: impl Fn(u32, bool) -> Option<String>) -> String {
    // The key is what follows the last `-` that is not the key itself (`ctrl--`).
    let at = accel
        .char_indices()
        .rev()
        .skip(1)
        .find(|(_, c)| *c == '-')
        .map_or(0, |(i, _)| i.saturating_add(1));
    let (mods, key) = accel.split_at(at);
    let plain_mods = mods.replace("shift-", "");
    let shifted = plain_mods.len() != mods.len() || key == "+";
    let found = LAYOUT_KEYS
        .into_iter()
        .find(|vk| vk_name(*vk, false) == Some(key) || vk_name(*vk, true) == Some(key))
        .and_then(|vk| name(vk, shifted));
    match found {
        Some(typed) => format!("{plain_mods}{typed}"),
        None => accel.to_owned(),
    }
}

/// Resolves a Win32 key event from WebView2 against the PC keymap for `flags`.
///
/// Returns `None` when WebView2 should handle the key itself (page typing, `Ctrl+C`/`V`/`X`/`A`/
/// `Z`, flag-disabled chords, or unknown keys).
pub fn match_key(
    keymap: &Keymap,
    flags: &Flags,
    vk: u32,
    ctrl: bool,
    alt: bool,
    shift: bool,
) -> Option<AccelAction> {
    let accel = vk_to_accel(vk, ctrl, alt, shift)?;
    if let Some(extra) = WINDOWS_EXTRAS.iter().find(|e| e.accel == accel) {
        return Some(AccelAction::Command {
            id: extra.id,
            params: extra.params,
        });
    }

    for binding in keymap.active_bindings(flags) {
        if binding.accel == accel {
            if silent_without_spaces(binding.id, flags.spaces) {
                return None;
            }
            return Some(AccelAction::Command {
                id: binding.id,
                params: binding.params,
            });
        }
    }

    for key in keymap.active_window_keys(flags) {
        if key.accel == accel {
            return Some(AccelAction::Window(key.action));
        }
    }

    for key in keymap.system_keys() {
        if key.accel == accel {
            return match key.action {
                SystemAction::CloseWindow | SystemAction::Quit => Some(AccelAction::Quit),
                // Let WebView2 handle page text editing (`Ctrl+C/V/X/A/Z/Shift+Z`) natively.
                SystemAction::Undo
                | SystemAction::Redo
                | SystemAction::Cut
                | SystemAction::Copy
                | SystemAction::Paste
                | SystemAction::SelectAll
                | SystemAction::Hide
                | SystemAction::HideOthers
                | SystemAction::Minimize => None,
            };
        }
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pc() -> Keymap {
        Keymap::default().for_pc()
    }

    #[test]
    fn ctrl_l_and_core_browser_chords_match_while_page_has_focus() {
        let km = pc();
        let flags = Flags::default();
        assert_eq!(
            match_key(&km, &flags, 0x4C, true, false, false),
            Some(AccelAction::Command {
                id: "field.focus",
                params: None,
            })
        );
        assert_eq!(
            match_key(&km, &flags, 0x54, true, false, false),
            Some(AccelAction::Command {
                id: "tab.new",
                params: None,
            })
        );
        assert_eq!(
            match_key(&km, &flags, 0x57, true, false, false),
            Some(AccelAction::Command {
                id: "tab.close",
                params: None,
            })
        );
        assert_eq!(
            match_key(&km, &flags, 0x52, true, false, false),
            Some(AccelAction::Command {
                id: "tab.reload",
                params: None,
            })
        );
        assert_eq!(
            match_key(&km, &flags, 0x46, true, false, false),
            Some(AccelAction::Window(WindowAction::FindOpen))
        );
        assert_eq!(
            match_key(&km, &flags, 0x50, true, false, false),
            Some(AccelAction::Command {
                id: "page.print",
                params: None,
            })
        );
        assert_eq!(
            match_key(&km, &flags, 0x33, true, false, false),
            Some(AccelAction::Command {
                id: "tab.selectIndex",
                params: Some(r#"{"index":3}"#),
            })
        );
        // Ctrl+Shift+Q and Ctrl+Shift+W quit.
        assert_eq!(
            match_key(&km, &flags, 0x51, true, false, true),
            Some(AccelAction::Quit)
        );
        assert_eq!(
            match_key(&km, &flags, 0x57, true, false, true),
            Some(AccelAction::Quit)
        );
    }

    #[test]
    fn ctrl_shift_r_reloads_past_the_caches_and_f9_is_the_reader() {
        // Every Windows browser's hard reload, and Edge's reader key (`Keymap::for_pc`), from the
        // page as from the window: WebView2 hands both keys over.
        let km = pc();
        let flags = Flags::default();
        assert_eq!(
            match_key(&km, &flags, 0x52, true, false, true),
            Some(AccelAction::Command {
                id: "tab.reload",
                params: Some(r#"{"fromOrigin":true}"#),
            })
        );
        assert_eq!(
            match_key(&km, &flags, 0x78, false, false, false),
            Some(AccelAction::Command {
                id: "reader.toggle",
                params: None,
            })
        );
        assert_eq!(
            vk_to_accel(0x78, false, false, false).as_deref(),
            Some("f9")
        );
        // Other bare keys still reach the page.
        assert_eq!(vk_to_accel(0x52, false, false, false), None);
    }

    #[test]
    fn windows_browser_extras_f5_and_alt_arrows_work() {
        let km = pc();
        let flags = Flags::default();
        assert_eq!(
            match_key(&km, &flags, 0x74, false, false, false),
            Some(AccelAction::Command {
                id: "tab.reload",
                params: None,
            })
        );
        assert_eq!(
            match_key(&km, &flags, 0x74, true, false, false),
            Some(AccelAction::Command {
                id: "tab.reload",
                params: Some(r#"{"fromOrigin":true}"#),
            })
        );
        assert_eq!(
            match_key(&km, &flags, 0x25, false, true, false),
            Some(AccelAction::Command {
                id: "tab.back",
                params: None,
            })
        );
        assert_eq!(
            match_key(&km, &flags, 0x27, false, true, false),
            Some(AccelAction::Command {
                id: "tab.forward",
                params: None,
            })
        );
    }

    /// #28 (D-06): with `split_view` on, Ctrl+Alt+N is Split Current Page; Ctrl+Left/Right stay
    /// with the page (word moves in its text fields), flag on or off. Off, Ctrl+Alt+N reaches the
    /// page too.
    #[test]
    fn split_view_takes_ctrl_alt_n_and_never_ctrl_arrows() {
        let km = pc();
        let on = Flags::default();
        let off = Flags {
            split_view: false,
            ..Flags::default()
        };
        assert_eq!(
            match_key(&km, &on, 0x4E, true, true, false),
            Some(AccelAction::Command {
                id: "split.open",
                params: None,
            })
        );
        assert_eq!(match_key(&km, &off, 0x4E, true, true, false), None);
        for flags in [&off, &on] {
            for vk in [0x25_u32, 0x27] {
                assert_eq!(
                    match_key(&km, flags, vk, true, false, false),
                    None,
                    "{vk:#x}"
                );
                assert_eq!(
                    match_key(&km, flags, vk, true, false, true),
                    None,
                    "{vk:#x}"
                );
            }
        }
        // Ctrl+Alt+Left/Right stay Space prev/next (with spaces on), whatever split view says.
        let both = Flags {
            spaces: true,
            split_view: true,
            ..Flags::default()
        };
        assert_eq!(
            match_key(&km, &both, 0x25, true, true, false),
            Some(AccelAction::Command {
                id: "space.prev",
                params: None,
            })
        );
    }

    #[test]
    fn page_editing_and_plain_typing_stay_with_the_page() {
        let km = pc();
        let flags = Flags::default();
        // Plain letters / digits / shift-letters are never intercepted.
        for vk in [0x41_u32, 0x4C, 0x31, 0x08, 0x09] {
            assert_eq!(match_key(&km, &flags, vk, false, false, false), None);
            assert_eq!(match_key(&km, &flags, vk, false, false, true), None);
        }
        // Cut, Copy, Paste, Select All, Undo, Redo go to the page.
        for (vk, shift) in [
            (0x43_u32, false), // Ctrl+C
            (0x56, false),     // Ctrl+V
            (0x58, false),     // Ctrl+X
            (0x41, false),     // Ctrl+A
            (0x5A, false),     // Ctrl+Z
            (0x5A, true),      // Ctrl+Shift+Z
        ] {
            assert_eq!(
                match_key(&km, &flags, vk, true, false, shift),
                None,
                "vk {vk:#x} shift {shift}"
            );
        }
    }

    #[test]
    fn zoom_and_flag_gated_chords_respect_flags() {
        let km = pc();
        let off = Flags::default();
        let on = Flags {
            tab_switching: true,
            web_inspector: true,
            ..Flags::default()
        };
        // Ctrl+K is only intercepted when `tab_switching` is on (R6).
        assert_eq!(match_key(&km, &off, 0x4B, true, false, false), None);
        assert_eq!(
            match_key(&km, &on, 0x4B, true, false, false),
            Some(AccelAction::Window(WindowAction::SearchTabs))
        );
        // Ctrl+Alt+I only when `web_inspector` is on (R6).
        assert_eq!(match_key(&km, &off, 0x49, true, true, false), None);
        assert!(matches!(
            match_key(&km, &on, 0x49, true, true, false),
            Some(AccelAction::Command {
                id: "page.inspect",
                ..
            })
        ));
        // Ctrl+= and Ctrl+Shift+= (Ctrl++) both zoom in; Ctrl+- zooms out; Ctrl+0 resets.
        assert_eq!(
            match_key(&km, &off, 0xBB, true, false, false),
            Some(AccelAction::Command {
                id: "page.zoom",
                params: Some(r#"{"step":"in"}"#),
            })
        );
        assert_eq!(
            match_key(&km, &off, 0xBB, true, false, true),
            Some(AccelAction::Command {
                id: "page.zoom",
                params: Some(r#"{"step":"in"}"#),
            })
        );
        assert_eq!(
            match_key(&km, &off, 0xBD, true, false, false),
            Some(AccelAction::Command {
                id: "page.zoom",
                params: Some(r#"{"step":"out"}"#),
            })
        );
        assert_eq!(
            match_key(&km, &off, 0x30, true, false, false),
            Some(AccelAction::Command {
                id: "page.zoom",
                params: Some(r#"{"step":"reset"}"#),
            })
        );
    }

    #[test]
    fn pc_space_shortcuts_alt_digits_and_ctrl_alt_arrows_respect_spaces_flag() {
        let km = pc();
        let off = Flags::default();
        let on = Flags {
            spaces: true,
            ..Flags::default()
        };
        // With `spaces` off (R6), Alt+1..9 and Ctrl+Alt+Left/Right pass through to the page.
        for vk in 0x31_u32..=0x39 {
            assert_eq!(match_key(&km, &off, vk, false, true, false), None);
        }
        assert_eq!(match_key(&km, &off, 0x25, true, true, false), None);
        assert_eq!(match_key(&km, &off, 0x27, true, true, false), None);

        // With `spaces` on, Alt+1..9 select spaces 1..9 and Ctrl+Alt+Left/Right step prev/next.
        for (idx, vk) in (1_u8..=9).zip(0x31_u32..=0x39) {
            let expected_params = format!(r#"{{"index":{idx}}}"#);
            let got = match_key(&km, &on, vk, false, true, false);
            assert!(
                matches!(
                    got,
                    Some(AccelAction::Command {
                        id: "space.enterIndex",
                        params: Some(p),
                    }) if p == expected_params
                ),
                "Alt+{idx}: got {got:?}"
            );
        }
        assert_eq!(
            match_key(&km, &on, 0x25, true, true, false),
            Some(AccelAction::Command {
                id: "space.prev",
                params: None,
            })
        );
        assert_eq!(
            match_key(&km, &on, 0x27, true, true, false),
            Some(AccelAction::Command {
                id: "space.next",
                params: None,
            })
        );
    }

    /// The Thai Kedmanee layout: what each key of `LAYOUT_KEYS` types, plain and with Shift.
    const THAI: [(u32, char, char); 16] = [
        (0x30, 'จ', '๗'),
        (0x31, 'ๅ', '+'),
        (0x32, '/', '๑'),
        (0x33, '-', '๒'),
        (0x34, 'ภ', '๓'),
        (0x35, 'ถ', '๔'),
        (0x36, '\u{e38}', '\u{e39}'),
        (0x37, '\u{e36}', '฿'),
        (0x38, 'ค', '๕'),
        (0x39, 'ต', '๖'),
        (0xBB, 'ช', '๙'),
        (0xBC, 'ม', 'ฒ'),
        (0xBD, 'ข', '๘'),
        (0xBE, 'ใ', 'ฬ'),
        (0xDB, 'บ', 'ฐ'),
        (0xDD, 'ล', ','),
    ];

    /// The US layout, the same way.
    const US: [(u32, char, char); 16] = [
        (0x30, '0', ')'),
        (0x31, '1', '!'),
        (0x32, '2', '@'),
        (0x33, '3', '#'),
        (0x34, '4', '$'),
        (0x35, '5', '%'),
        (0x36, '6', '^'),
        (0x37, '7', '&'),
        (0x38, '8', '*'),
        (0x39, '9', '('),
        (0xBB, '=', '+'),
        (0xBC, ',', '<'),
        (0xBD, '-', '_'),
        (0xBE, '.', '>'),
        (0xDB, '[', '{'),
        (0xDD, ']', '}'),
    ];

    fn named(
        layout: &'static [(u32, char, char); 16],
    ) -> impl Fn(u32, bool) -> Option<String> + Copy {
        |vk, shift| {
            let (_, plain, shifted) = layout.iter().find(|(k, ..)| *k == vk)?;
            Some(if shift { shifted } else { plain }.to_string())
        }
    }

    #[test]
    fn digit_and_punctuation_keys_are_named_as_the_thai_layout_types_them() {
        for (accel, thai) in [
            ("alt-1", "alt-ๅ"),
            ("alt-9", "alt-ต"),
            ("ctrl-,", "ctrl-ม"),
            ("ctrl--", "ctrl-ข"),
            ("ctrl-=", "ctrl-ช"),
            ("ctrl-+", "ctrl-๙"),
            ("ctrl-3", "ctrl--"),
            ("ctrl-shift-[", "ctrl-ฐ"),
            ("ctrl-shift-]", "ctrl-,"),
            // Letters and named keys are the same key in every layout.
            ("ctrl-t", "ctrl-t"),
            ("ctrl-shift-t", "ctrl-shift-t"),
            ("ctrl-alt-left", "ctrl-alt-left"),
            ("f5", "f5"),
            ("shift-enter", "shift-enter"),
        ] {
            assert_eq!(in_layout(accel, named(&THAI)), thai, "{accel}");
        }
        assert_eq!(in_layout("ctrl-shift-[", named(&US)), "ctrl-{");
        // A key that types nothing keeps its name.
        assert_eq!(in_layout("alt-1", |_, _| None), "alt-1");
    }

    /// The whole PC keymap in both layouts: no two shortcuts land on one name (Thai Ctrl+3 was
    /// zoom out), GPUI can read every name, and nothing on a US keyboard changes but the way a
    /// shifted key is written.
    #[test]
    fn no_two_pc_shortcuts_share_a_key_in_the_thai_layout() {
        let km = pc();
        let accels = km.accelerators();
        for layout in [&US, &THAI] {
            let mut seen = std::collections::HashMap::new();
            for accel in &accels {
                let bound = in_layout(accel, named(layout));
                let stroke = gpui::Keystroke::parse_with_os(&bound, gpui::OperatingSystem::Windows);
                let stroke = stroke.unwrap_or_else(|e| panic!("{accel} as {bound}: {e}"));
                assert!(bound.ends_with(&stroke.key), "{accel}: {bound}: {stroke:?}");
                if let Some(other) = seen.insert(bound.clone(), accel) {
                    assert_eq!(other, accel, "both are {bound}");
                }
            }
        }
        for accel in accels.iter().filter(|a| !a.contains("shift-")) {
            assert_eq!(&in_layout(accel, named(&US)), accel);
        }
    }

    #[test]
    fn windows_extras_pass_command_schemas_parse_in_gpui_and_do_not_collide_with_pc_keymap() {
        let registry = emblem_engine::Registry::build(emblem_engine::cmds::all()).unwrap();
        let pc = pc();
        let pc_accels = pc.accelerators();
        for extra in WINDOWS_EXTRAS {
            let spec = registry
                .get(extra.id)
                .unwrap_or_else(|| panic!("unknown command `{}`", extra.id));
            let val: serde_json::Value = extra
                .params
                .map(|p| serde_json::from_str(p).unwrap())
                .unwrap_or_else(|| serde_json::json!({}));
            assert!(
                spec.check_params(&val).is_ok(),
                "{}: {} {}",
                extra.accel,
                extra.id,
                val
            );
            assert!(
                gpui::Keystroke::parse(extra.accel).is_ok(),
                "{} is not a valid GPUI keystroke",
                extra.accel
            );
            assert!(
                !pc_accels.contains(&extra.accel),
                "WINDOWS_EXTRAS `{}` collides with Keymap::for_pc()",
                extra.accel
            );
        }
    }
}
