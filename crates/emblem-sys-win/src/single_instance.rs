//! Single-instance link handoff on Windows (`WM_COPYDATA` over a per-process message-only
//! `HWND_MESSAGE` window, R5/R9).
//!
//! When Windows invokes `"emblem.exe" -- "<url-or-file>"` as the default browser while Emblem is
//! already running for that world (`OpenError::Locked`), the new process verifies the owning PID
//! from `<profile>/emblem.pid`, grants foreground permission (`AllowSetForegroundWindow`), and
//! forwards the UTF-8 NUL-separated arguments to that PID's `EmblemLinkTarget` message-only window
//! via `SendMessageTimeoutW(WM_COPYDATA)`. The running Emblem receives them on its GPUI main UI
//! thread inside `trampoline::guard` (zero extra threads), filters them through `links::openable`,
//! opens each accepted link in a new tab, and brings the window to the front.

#![allow(unsafe_code)]

use std::sync::OnceLock;

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, CreateWindowExW, DefWindowProcW, DestroyWindow, FindWindowExW,
    GWLP_USERDATA, GetWindowLongPtrW, GetWindowThreadProcessId, HWND_MESSAGE, IsWindow,
    RegisterClassW, SMTO_ABORTIFHUNG, SMTO_NORMAL, SendMessageTimeoutW, SetWindowLongPtrW,
    WM_COPYDATA, WM_NCDESTROY, WNDCLASSW,
};
use windows::core::w;

use crate::trampoline;

/// `COPYDATASTRUCT::dwData` tag identifying Emblem link-handoff payloads (`"EMBL"`).
const COPYDATA_MAGIC: usize = 0x454D_424C;

/// Hard upper bound on serialized `WM_COPYDATA` link payload size (64 KiB).
pub const MAX_PAYLOAD_BYTES: usize = 64 * 1024;

/// Maximum number of link arguments encoded/decoded in one handoff message.
pub const MAX_LINKS: usize = 32;

/// Timeout for `SendMessageTimeoutW` so a hung instance never stalls a shell click.
const SEND_TIMEOUT_MS: u32 = 2_000;

type LinkCallback = Box<dyn Fn(Vec<String>)>;

static LINK_CLASS: OnceLock<bool> = OnceLock::new();

fn ensure_link_class() -> bool {
    *LINK_CLASS.get_or_init(|| {
        // SAFETY: `GetModuleHandleW(None)` returns the current executable's `HMODULE`.
        let hinstance = unsafe { GetModuleHandleW(None) }.unwrap_or_default();
        let wc = WNDCLASSW {
            lpfnWndProc: Some(link_wnd_proc),
            hInstance: hinstance.into(),
            lpszClassName: w!("EmblemLinkTarget"),
            ..WNDCLASSW::default()
        };
        // SAFETY: registers our private Win32 message-only window class with a guarded WndProc.
        unsafe { RegisterClassW(&wc) != 0 }
    })
}

/// Encodes up to `MAX_LINKS` non-empty URL/path arguments into a NUL-separated UTF-8 buffer
/// capped at `MAX_PAYLOAD_BYTES`. Returns `None` if no usable entries fit.
pub fn encode_links(urls: &[String]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let mut count = 0_usize;
    for raw in urls {
        if count >= MAX_LINKS {
            break;
        }
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.as_bytes().contains(&0) {
            continue;
        }
        let needed = trimmed.len().saturating_add(usize::from(!out.is_empty()));
        if out.len().saturating_add(needed) > MAX_PAYLOAD_BYTES {
            break;
        }
        if !out.is_empty() {
            out.push(0);
        }
        out.extend_from_slice(trimmed.as_bytes());
        count = count.saturating_add(1);
    }
    (!out.is_empty()).then_some(out)
}

/// Decodes a NUL-separated UTF-8 link payload received via `WM_COPYDATA`, enforcing
/// `MAX_PAYLOAD_BYTES` and `MAX_LINKS`.
pub fn decode_links(bytes: &[u8]) -> Vec<String> {
    if bytes.is_empty() || bytes.len() > MAX_PAYLOAD_BYTES {
        return Vec::new();
    }
    bytes
        .split(|&b| b == 0)
        .filter_map(|part| std::str::from_utf8(part).ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .take(MAX_LINKS)
        .map(str::to_owned)
        .collect()
}

// SAFETY: matches Win32 `WNDPROC` (`extern "system"`) ABI; body starts with `trampoline::guard`.
unsafe extern "system" fn link_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    trampoline::guard(|| {
        // SAFETY: reads our `Box<LinkCallback>` pointer stored in `GWLP_USERDATA`.
        let raw_bits = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) }.cast_unsigned();
        if msg == WM_NCDESTROY {
            if raw_bits != 0 {
                // SAFETY: clears `GWLP_USERDATA` before reclaiming the callback allocation once.
                let _prev = unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) };
                let ptr = std::ptr::with_exposed_provenance_mut::<LinkCallback>(raw_bits);
                // SAFETY: `ptr` was allocated via `Box::into_raw` in `LinkReceiver::new`.
                drop(unsafe { Box::from_raw(ptr) });
            }
            return LRESULT(0);
        }
        if msg == WM_COPYDATA && raw_bits != 0 {
            let cds_ptr =
                std::ptr::with_exposed_provenance::<COPYDATASTRUCT>(lparam.0.cast_unsigned());
            if !cds_ptr.is_null() {
                // SAFETY: Windows guarantees `lparam` points to a valid `COPYDATASTRUCT` for the
                // duration of `WM_COPYDATA`.
                let cds = unsafe { &*cds_ptr };
                let len = usize::try_from(cds.cbData).unwrap_or(usize::MAX);
                if cds.dwData == COPYDATA_MAGIC
                    && len > 0
                    && len <= MAX_PAYLOAD_BYTES
                    && !cds.lpData.is_null()
                {
                    // SAFETY: `lpData` is valid for `len` bytes during `WM_COPYDATA`.
                    let bytes = unsafe { std::slice::from_raw_parts(cds.lpData.cast::<u8>(), len) };
                    let urls = decode_links(bytes);
                    if !urls.is_empty() {
                        let cb_ptr = std::ptr::with_exposed_provenance::<LinkCallback>(raw_bits);
                        // SAFETY: `cb_ptr` stays valid until `WM_NCDESTROY` reclaims it.
                        let cb = unsafe { &*cb_ptr };
                        cb(urls);
                        return LRESULT(1);
                    }
                }
            }
            return LRESULT(0);
        }
        // SAFETY: forwards all other messages to Win32 default window procedure.
        unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
    })
}

/// Hidden `HWND_MESSAGE` receiver running on the main UI thread that accepts forwarded URLs from
/// subsequent `emblem.exe` launches for the same world.
pub struct LinkReceiver {
    hwnd: HWND,
}

impl LinkReceiver {
    /// Creates the `EmblemLinkTarget` message-only window on the current UI thread.
    pub fn new(on_links: impl Fn(Vec<String>) + 'static) -> Option<Self> {
        if !ensure_link_class() {
            return None;
        }
        // SAFETY: `GetModuleHandleW(None)` returns the current executable's `HMODULE`.
        let hinstance = unsafe { GetModuleHandleW(None) }.unwrap_or_default();
        // SAFETY: creates a message-only window (`HWND_MESSAGE`) owned by the current UI thread.
        let hwnd = unsafe {
            CreateWindowExW(
                Default::default(),
                w!("EmblemLinkTarget"),
                w!("EmblemLinkTarget"),
                Default::default(),
                0,
                0,
                0,
                0,
                Some(HWND_MESSAGE),
                None,
                Some(hinstance.into()),
                None,
            )
        }
        .ok()?;

        let boxed: Box<LinkCallback> = Box::new(Box::new(on_links));
        let raw = Box::into_raw(boxed).expose_provenance().cast_signed();
        // SAFETY: stores the callback pointer in `GWLP_USERDATA`; reclaimed in `WM_NCDESTROY`.
        let _prev = unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, raw) };
        Some(Self { hwnd })
    }
}

impl Drop for LinkReceiver {
    fn drop(&mut self) {
        // SAFETY: checks whether `self.hwnd` is still valid on the UI thread.
        if unsafe { IsWindow(Some(self.hwnd)).as_bool() } {
            // SAFETY: destroys our message-only window (triggering `WM_NCDESTROY` cleanup).
            let _ok = unsafe { DestroyWindow(self.hwnd) };
        }
    }
}

/// Finds the `EmblemLinkTarget` message-only window owned by `target_pid`.
fn find_target_for_pid(target_pid: u32) -> Option<HWND> {
    let mut after: Option<HWND> = None;
    for _ in 0..1024 {
        // SAFETY: enumerates `EmblemLinkTarget` windows under `HWND_MESSAGE`.
        let Ok(hwnd) =
            (unsafe { FindWindowExW(Some(HWND_MESSAGE), after, w!("EmblemLinkTarget"), None) })
        else {
            break;
        };
        if hwnd.0.is_null() {
            break;
        }
        let mut pid = 0_u32;
        // SAFETY: queries owning process id of the enumerated window.
        let _tid = unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
        if pid == target_pid {
            return Some(hwnd);
        }
        after = Some(hwnd);
    }
    None
}

/// Forwards `urls` to the running Emblem instance identified by `pid` (from `<profile>/emblem.pid`).
/// Returns `true` if the running instance acknowledged receipt.
pub fn forward_links(pid: i32, urls: &[String]) -> bool {
    let Ok(target_pid) = u32::try_from(pid) else {
        return false;
    };
    if target_pid == 0 || target_pid == std::process::id() {
        return false;
    }
    forward_links_to_pid(target_pid, urls)
}

fn forward_links_to_pid(target_pid: u32, urls: &[String]) -> bool {
    let Some(payload) = encode_links(urls) else {
        return false;
    };
    let Ok(cb_data) = u32::try_from(payload.len()) else {
        return false;
    };
    let Some(target) = find_target_for_pid(target_pid) else {
        return false;
    };
    // SAFETY: allows the target Emblem process to bring itself to the foreground.
    let _allowed = unsafe { AllowSetForegroundWindow(target_pid) };
    let cds = COPYDATASTRUCT {
        dwData: COPYDATA_MAGIC,
        cbData: cb_data,
        lpData: payload.as_ptr().cast_mut().cast(),
    };
    let mut result = 0_usize;
    let lparam = LPARAM((&raw const cds).expose_provenance().cast_signed());
    // SAFETY: `cds` and `payload` remain valid for the entire synchronous `SendMessageTimeoutW`.
    let sent = unsafe {
        SendMessageTimeoutW(
            target,
            WM_COPYDATA,
            WPARAM(0),
            lparam,
            SMTO_ABORTIFHUNG | SMTO_NORMAL,
            SEND_TIMEOUT_MS,
            Some(&mut result),
        )
    };
    sent.0 != 0 && result == 1
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    #[test]
    fn encode_and_decode_round_trip_and_enforce_caps() {
        let input = vec![
            " https://example.com/a?b=1 ".to_owned(),
            String::new(),
            "bad\0null".to_owned(),
            r"C:\Users\me\my page.html".to_owned(),
        ];
        let encoded = encode_links(&input).unwrap();
        assert_eq!(
            decode_links(&encoded),
            vec![
                "https://example.com/a?b=1".to_owned(),
                r"C:\Users\me\my page.html".to_owned(),
            ]
        );

        assert_eq!(encode_links(&[]), None);
        assert_eq!(encode_links(&["   ".to_owned()]), None);

        // Over-cap count stops at MAX_LINKS.
        let many: Vec<String> = (0..50).map(|i| format!("https://h{i}.test/")).collect();
        let encoded_many = encode_links(&many).unwrap();
        assert_eq!(decode_links(&encoded_many).len(), MAX_LINKS);

        // Over-cap byte slice is rejected on decode.
        let huge = vec![b'a'; MAX_PAYLOAD_BYTES + 1];
        assert!(decode_links(&huge).is_empty());
    }

    #[test]
    fn forward_links_refuses_invalid_and_self_pid() {
        let urls = vec!["https://example.com/".to_owned()];
        assert!(!forward_links(0, &urls));
        assert!(!forward_links(-1, &urls));
        if let Ok(self_pid) = i32::try_from(std::process::id()) {
            assert!(!forward_links(self_pid, &urls));
        }
    }

    #[test]
    fn link_receiver_accepts_copydata_payload_on_current_thread() {
        let got: Rc<RefCell<Vec<Vec<String>>>> = Rc::new(RefCell::new(Vec::new()));
        let got_cb = Rc::clone(&got);
        let receiver = LinkReceiver::new(move |urls| {
            got_cb.borrow_mut().push(urls);
        })
        .expect("LinkReceiver created");

        let sent = vec![
            "https://emblem.test/welcome".to_owned(),
            r"C:\Docs\hello world.html".to_owned(),
        ];
        assert!(forward_links_to_pid(std::process::id(), &sent));
        assert_eq!(got.borrow().as_slice(), &[sent]);

        drop(receiver);
        assert!(!forward_links_to_pid(
            std::process::id(),
            &["https://after-drop.test/".to_owned()]
        ));
    }
}
