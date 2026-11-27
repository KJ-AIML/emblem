//! Windows taskbar and Alt+Tab window icon loaded from the repository's single committed
//! `assets/Emblem.icns` (P7 W1).
//!
//! Apple `.icns` stores raw PNG payloads for modern sizes (`ic08` = 256×256, `ic11` = 32×32,
//! `ic12` = 64×64), and Win32 `CreateIconFromResourceEx` decodes PNG icons natively since Windows
//! Vista — so Windows reuses `assets/Emblem.icns` directly with zero duplicate icon files and zero
//! extra crates.

#![allow(unsafe_code)]

use std::sync::OnceLock;

use gpui::Window;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateIconFromResourceEx, HICON, ICON_BIG, ICON_SMALL, LR_DEFAULTCOLOR, SendMessageW,
    WM_SETICON,
};

use crate::host_view::native_of;

const EMBLEM_ICNS: &[u8] = include_bytes!("../../../assets/Emblem.icns");
const PNG_MAGIC: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
const ICON_VERSION: u32 = 0x0003_0000;

/// Cached `(big_hicon, small_hicon)` raw addresses (valid for the lifetime of the process so
/// `WM_SETICON` handles stay live for every window without per-window leaks).
static APP_ICONS: OnceLock<(usize, usize)> = OnceLock::new();

/// Extracts the PNG payload for `tag` (e.g. `b"ic08"` for 256×256, `b"ic11"` for 32×32) from an
/// `.icns` blob. Pure and bounds-checked.
pub(crate) fn extract_icns_png<'a>(icns: &'a [u8], tag: &[u8; 4]) -> Option<&'a [u8]> {
    if icns.len() < 8 || &icns[..4] != b"icns" {
        return None;
    }
    let mut offset = 8_usize;
    while offset.checked_add(8)? <= icns.len() {
        let chunk_tag = &icns[offset..offset + 4];
        let size_bytes: [u8; 4] = icns[offset + 4..offset + 8].try_into().ok()?;
        let size = usize::try_from(u32::from_be_bytes(size_bytes)).ok()?;
        if size < 8 {
            return None;
        }
        let end = offset.checked_add(size)?;
        if end > icns.len() {
            return None;
        }
        if chunk_tag == tag {
            let payload = &icns[offset + 8..end];
            return payload.starts_with(PNG_MAGIC).then_some(payload);
        }
        offset = end;
    }
    None
}

/// Decodes a PNG chunk from `EMBLEM_ICNS` into a Win32 `HICON` of `size`×`size` pixels.
fn create_hicon(tag: &[u8; 4], size: i32) -> Option<HICON> {
    let png = extract_icns_png(EMBLEM_ICNS, tag)?;
    // SAFETY: `png` is a valid PNG slice; `CreateIconFromResourceEx` decodes PNG icon resources
    // natively on Windows Vista+ and returns an `HICON` handle or an error.
    let res =
        unsafe { CreateIconFromResourceEx(png, true, ICON_VERSION, size, size, LR_DEFAULTCOLOR) };
    res.ok()
}

fn cached_icons() -> (HICON, HICON) {
    let &(big_addr, small_addr) = APP_ICONS.get_or_init(|| {
        // 256×256 for `ICON_BIG` (taskbar / Alt+Tab), 64×64 falling back to 32×32 for `ICON_SMALL`
        // (crisp at 100%–200% DPI).
        let big = create_hicon(b"ic08", 256)
            .or_else(|| create_hicon(b"ic07", 128))
            .map_or(0, |h| h.0.expose_provenance());
        let small = create_hicon(b"ic12", 64)
            .or_else(|| create_hicon(b"ic11", 32))
            .map_or(big, |h| h.0.expose_provenance());
        (big, small)
    });
    (
        HICON(std::ptr::with_exposed_provenance_mut(big_addr)),
        HICON(std::ptr::with_exposed_provenance_mut(small_addr)),
    )
}

/// Sets `ICON_BIG` and `ICON_SMALL` on `hwnd` so the Windows taskbar and Alt+Tab switcher display
/// Emblem's icon. Returns `true` when at least one icon handle was applied.
pub(crate) fn apply_to_hwnd(hwnd: HWND) -> bool {
    let (big, small) = cached_icons();
    let mut applied = false;
    if !big.is_invalid() {
        let lp = LPARAM(big.0.expose_provenance().cast_signed());
        // SAFETY: `hwnd` is a live top-level window on the UI thread and `big` is a process-lifetime `HICON`.
        let _prev = unsafe {
            SendMessageW(
                hwnd,
                WM_SETICON,
                Some(WPARAM(usize::try_from(ICON_BIG).unwrap_or(1))),
                Some(lp),
            )
        };
        applied = true;
    }
    if !small.is_invalid() {
        let lp = LPARAM(small.0.expose_provenance().cast_signed());
        // SAFETY: `hwnd` is a live top-level window on the UI thread and `small` is a process-lifetime `HICON`.
        let _prev = unsafe {
            SendMessageW(
                hwnd,
                WM_SETICON,
                Some(WPARAM(usize::try_from(ICON_SMALL).unwrap_or(0))),
                Some(lp),
            )
        };
        applied = true;
    }
    applied
}

/// Applies Emblem's taskbar and Alt+Tab icon to a GPUI `Window`.
pub fn apply_to_window(window: &Window) -> bool {
    native_of(window).is_ok_and(apply_to_hwnd)
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::UI::WindowsAndMessaging::DestroyIcon;

    #[test]
    fn extracts_and_decodes_big_and_small_icons_from_emblem_icns() {
        let big_png = extract_icns_png(EMBLEM_ICNS, b"ic08").expect("256px ic08 PNG");
        assert!(big_png.starts_with(PNG_MAGIC));
        let small_png = extract_icns_png(EMBLEM_ICNS, b"ic12").expect("64px ic12 PNG");
        assert!(small_png.starts_with(PNG_MAGIC));

        let big = create_hicon(b"ic08", 256).expect("Win32 HICON from 256px PNG");
        assert!(!big.is_invalid());
        // SAFETY: test-created `HICON` not shared with any window.
        let _ok = unsafe { DestroyIcon(big) };

        let small = create_hicon(b"ic12", 64).expect("Win32 HICON from 64px PNG");
        assert!(!small.is_invalid());
        // SAFETY: test-created `HICON` not shared with any window.
        let _ok = unsafe { DestroyIcon(small) };
    }

    #[test]
    fn rejects_invalid_or_truncated_icns_data() {
        assert_eq!(extract_icns_png(b"", b"ic08"), None);
        assert_eq!(extract_icns_png(b"nope12345678", b"ic08"), None);
        // Chunk size smaller than 8-byte header.
        assert_eq!(
            extract_icns_png(b"icns\x00\x00\x00\x10ic08\x00\x00\x00\x04", b"ic08"),
            None
        );
        // Chunk size extending past buffer end.
        assert_eq!(
            extract_icns_png(b"icns\x00\x00\x00\x20ic08\x00\x00\x00\xff", b"ic08"),
            None
        );
        // Valid chunk with non-PNG payload.
        assert_eq!(
            extract_icns_png(b"icns\x00\x00\x00\x14ic08\x00\x00\x00\x0cnotapng!", b"ic08"),
            None
        );
        // Missing tag.
        assert_eq!(extract_icns_png(EMBLEM_ICNS, b"zzzz"), None);
    }
}
