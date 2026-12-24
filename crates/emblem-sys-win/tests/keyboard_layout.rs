//! #76 (parity `D-06`): what `keyboard::key_name` says a key types is what GPUI calls the key,
//! under the real US and Thai (Kedmanee) layouts. `apps/emblem` binds its shortcuts by it.
#![cfg(windows)]
#![allow(unsafe_code)]

use emblem_sys_win::keyboard;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    ActivateKeyboardLayout, GetKeyboardLayout, GetKeyboardLayoutList, HKL, KLF_NOTELLSHELL,
    LoadKeyboardLayoutW, UnloadKeyboardLayout,
};
use windows_core::{PCWSTR, w};

/// A keyboard layout made current for this thread only; the old one comes back on drop, and a
/// layout the person does not have installed is unloaded again.
struct Layout {
    before: HKL,
    loaded: Option<HKL>,
}

impl Layout {
    /// `None` when this Windows cannot load the layout.
    fn activate(id: PCWSTR) -> Option<Layout> {
        // SAFETY: with no buffer the call only counts the layouts.
        let count = unsafe { GetKeyboardLayoutList(None) };
        let mut installed = vec![HKL::default(); usize::try_from(count).ok()?];
        // SAFETY: `installed` is writable for its whole length.
        unsafe { GetKeyboardLayoutList(Some(&mut installed)) };
        // SAFETY: reads the calling thread's own layout.
        let before = unsafe { GetKeyboardLayout(0) };
        // SAFETY: `id` is a NUL-terminated literal.
        let layout = unsafe { LoadKeyboardLayoutW(id, KLF_NOTELLSHELL) }.ok()?;
        let me = Layout {
            before,
            loaded: (!installed.contains(&layout)).then_some(layout),
        };
        // SAFETY: a layout just loaded; no process-wide flag, so only this thread changes.
        unsafe { ActivateKeyboardLayout(layout, KLF_NOTELLSHELL) }.ok()?;
        Some(me)
    }
}

impl Drop for Layout {
    fn drop(&mut self) {
        // SAFETY: the layout this thread had before.
        let _back = unsafe { ActivateKeyboardLayout(self.before, KLF_NOTELLSHELL) };
        if let Some(layout) = self.loaded {
            // SAFETY: loaded by `activate`, and no longer this thread's.
            let _gone = unsafe { UnloadKeyboardLayout(layout) };
        }
    }
}

/// Every name in GPUI's own mapper is for the layout current when it is made: a shortcut given to
/// it by character (`false`) must come back as the same character, on the same key.
#[test]
fn key_names_are_the_characters_of_the_current_layout() {
    // Keys 1, 3, `,`, `[`, `]`, `=`: plain, then with Shift.
    let vks = [0x31, 0x33, 0xBC, 0xDB, 0xDD, 0xBB];
    let mut ids = Vec::new();
    for (id, plain, shifted) in [
        (w!("00000409"), "13,[]=", "!#<{}+"),
        (w!("0000041E"), "ๅ-มบลช", "+๒ฒฐ,๙"),
    ] {
        let Some(_layout) = Layout::activate(id) else {
            eprintln!("skipped: this Windows cannot load the layout that types {plain}");
            continue;
        };
        ids.push(keyboard::layout());
        let names = |shift| -> String {
            vks.iter()
                .filter_map(|vk| keyboard::key_name(*vk, shift))
                .collect()
        };
        assert_eq!(names(false), plain);
        assert_eq!(names(true), shifted);
        let mapper = gpui_platform::current_platform(true).keyboard_mapper();
        for (vk, shift) in vks.iter().flat_map(|vk| [(*vk, false), (*vk, true)]) {
            let name = keyboard::key_name(vk, shift).unwrap();
            let stroke = gpui::Keystroke {
                modifiers: gpui::Modifiers::control(),
                key: name.clone(),
                key_char: None,
            };
            let bound = mapper.map_key_equivalent(stroke, false);
            assert_eq!(bound.inner().key, name);
            assert_eq!(bound.modifiers().shift, shift, "{name} is on another key");
        }
    }
    // A switch is seen.
    if let [us, thai] = ids[..] {
        assert_ne!(us, thai);
    }
    // A letter key keeps its Latin name in every layout; a key that types nothing has none.
    assert_eq!(keyboard::key_name(0x54, false).as_deref(), Some("t"));
    assert_eq!(keyboard::key_name(0x70, false), None);
}
