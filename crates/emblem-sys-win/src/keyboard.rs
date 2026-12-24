//! What the keys of the current keyboard layout type (#76): GPUI names a key by that character,
//! so a shortcut on a digit or punctuation key is bound by asking its virtual key here.

#![allow(unsafe_code)]

use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyboardLayout, MAPVK_VK_TO_CHAR, MAPVK_VK_TO_VSC, MapVirtualKeyW, ToUnicode, VK_SHIFT,
};

/// `ToUnicode` flags, as GPUI passes them: a menu is not active, and the keyboard's own state
/// (a dead key waiting for its letter) is left alone.
const LEAVE_THE_KEYBOARD_ALONE: u32 = 0x5;

/// An id of the calling thread's keyboard layout: compare it to see a switch. Windows tells a
/// window of a switch only while the window has the keyboard; with a page focused (another
/// process) nothing is sent, so the app asks before it matches a key.
pub fn layout() -> usize {
    // SAFETY: 0 is the calling thread; the call only reads.
    unsafe { GetKeyboardLayout(0) }.0.addr()
}

/// What GPUI calls the key `vk` in the current layout: the character it types, plain or with
/// Shift. `None` when it types nothing.
pub fn key_name(vk: u32, shift: bool) -> Option<String> {
    if !shift {
        // SAFETY: a lookup in the calling thread's layout.
        let data = unsafe { MapVirtualKeyW(vk, MAPVK_VK_TO_CHAR) };
        // The high word flags a dead key; the low word is the character.
        return char::from_u32(data & 0xFFFF)
            .filter(|c| *c != '\0')
            .map(|c| c.to_ascii_lowercase().to_string());
    }
    // SAFETY: as above.
    let scan = unsafe { MapVirtualKeyW(vk, MAPVK_VK_TO_VSC) };
    let mut state = [0_u8; 256];
    if let Some(key) = state.get_mut(usize::from(VK_SHIFT.0)) {
        *key = 0x80;
    }
    let mut typed = [0_u16; 8];
    // SAFETY: `state` is the 256 bytes the call reads and `typed` is writable for its length.
    let n = unsafe { ToUnicode(vk, scan, Some(&state), &mut typed, LEAVE_THE_KEYBOARD_ALONE) };
    // Negative: a dead key, whose own character was written.
    let n = usize::try_from(n.unsigned_abs()).ok()?;
    String::from_utf16(typed.get(..n)?)
        .ok()
        .filter(|s| s.chars().next().is_some_and(|c| !c.is_control()))
}
