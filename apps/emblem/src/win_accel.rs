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
        let off = Flags::default();
        let on = Flags {
            split_view: true,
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
