//! The platform facade (P7 audit `b7`): every OS-specific system or web-engine import in
//! `apps/emblem` goes through this module so the rest of the app stays platform-agnostic.
//!
//! On macOS this re-exports `emblem_sys_mac` as `sys` and `emblem_web_wk::WkEngine` as
//! `PageEngine`. On Windows (P7 W1) it re-exports `emblem_sys_win` and `emblem_web_wv2::WvEngine`.

#[cfg(windows)]
use std::path::PathBuf;

use emblem_blueprint::Keymap;

#[cfg(target_os = "macos")]
pub use emblem_sys_mac as sys;
#[cfg(target_os = "macos")]
pub use emblem_web_wk::{DownloadSetup, EventSink, WkEngine as PageEngine, is_agent_key};

#[cfg(windows)]
pub use emblem_sys_win as sys;
#[cfg(windows)]
pub use emblem_web_wv2::{
    DownloadSetup, EventSink, WvEngine as PageEngine, context_menu, is_agent_key,
};

/// Installs the panic sink for the web engine's FFI trampoline (R5).
#[cfg(target_os = "macos")]
pub fn set_web_panic_sink(sink: fn(&str)) {
    emblem_web_wk::wk::set_sink(sink);
}

/// Installs the panic sink for the web engine's FFI trampoline (R5).
#[cfg(windows)]
pub fn set_web_panic_sink(sink: fn(&str)) {
    emblem_web_wv2::wv::set_sink(sink);
}

/// The active OS keymap: Mac `cmd-*` bindings on macOS, PC `ctrl-*` bindings (`Keymap::for_pc`)
/// on Windows (P7 audit `b6`).
#[cfg(target_os = "macos")]
pub fn keymap() -> Keymap {
    Keymap::default()
}

/// The active OS keymap: PC `ctrl-*` bindings (`Keymap::for_pc`) on Windows (P7 audit `b6`).
#[cfg(windows)]
pub fn keymap() -> Keymap {
    Keymap::default().for_pc()
}

/// The Paste-and-Go / plain-paste chord on this platform (`cmd-shift-v` on macOS, `ctrl-shift-v`
/// on Windows).
#[cfg(target_os = "macos")]
pub const PLAIN_PASTE_ACCEL: &str = "cmd-shift-v";

/// The Paste-and-Go / plain-paste chord on Windows.
#[cfg(windows)]
pub const PLAIN_PASTE_ACCEL: &str = "ctrl-shift-v";

/// How GPUI's keys follow the keyboard layout (#76, parity `D-06`). On the Mac GPUI and AppKit
/// see to it, so the keymap is bound as written, once.
#[cfg(target_os = "macos")]
pub mod keys {
    pub fn layout() -> usize {
        0
    }

    pub fn bound(accel: &str) -> String {
        accel.to_owned()
    }
}

/// Windows: a key on a digit or punctuation key is bound under the name GPUI gives that key in the
/// current layout (`win_accel::in_layout`), and bound again when `layout` changes.
#[cfg(windows)]
pub mod keys {
    pub use emblem_sys_win::keyboard::layout;

    pub fn bound(accel: &str) -> String {
        crate::win_accel::in_layout(accel, emblem_sys_win::keyboard::key_name)
    }
}

/// Close Tab's first step (QA F-D): `true` when a native panel had the keyboard (the About panel):
/// it was closed (or, a sheet or a file panel, left alone) and no tab may close.
#[cfg(target_os = "macos")]
pub fn close_tab_in_native_panel() -> bool {
    emblem_sys_mac::close_tab_in_native_panel()
}

/// Windows: the app shows no native panel of its own that ⌘W/Ctrl+W could reach.
#[cfg(windows)]
pub fn close_tab_in_native_panel() -> bool {
    false
}

/// The OS's file panels are in, so a page can ask the person for a file. The Welcome page offers
/// "Bring your bookmarks" only then (`welcome::light_layout`), and the Bookmarks page offers
/// "Import…" and "Export…" only then.
#[cfg(target_os = "macos")]
pub const CAN_PICK_FILE: bool = true;

/// Windows: `emblem_sys_win::panels` answer "cancelled" at once until W4, so a "Choose file…"
/// would do nothing: the Welcome page does not offer the step, and the Bookmarks page does not
/// show "Import…" and "Export…".
#[cfg(windows)]
pub const CAN_PICK_FILE: bool = false;

/// Whether the local script socket (`emblem-bench`, `emblem-mcp`, parity `G-05`) is wired on this
/// OS. The Settings page dims `script_socket` when false (`B-03`). Both have it: a Unix socket on the
/// Mac, a named pipe on Windows (`script_transport`).
pub const HAS_SCRIPT_SOCKET: bool = true;

/// Whether Microsoft Edge WebView2 Runtime is missing on this machine. Windows only: on macOS
/// WebKit ships with the OS and nothing asks.
#[cfg(windows)]
pub fn webview2_missing() -> bool {
    emblem_web_wv2::env::runtime_version().is_none()
}

/// Starts WebView2 environment creation early on Windows (before GPUI initializes DirectX/shaders)
/// and, when `warm_store` is `Some`, kicks off the first WebView2 controller so `msedgewebview2.exe`
/// boots in parallel with GPUI (Issue #53).
#[cfg(windows)]
pub fn prewarm_web_engine(
    profile_dir: &std::path::Path,
    warm_store: Option<&emblem_primitives::StoreKey>,
) {
    emblem_web_wv2::prewarm_environment(profile_dir, warm_store);
}

/// The OS-native application-data root (`%LOCALAPPDATA%`) on Windows (P7 `b1`). macOS keeps
/// opening profiles under the home folder (`wiring::open_profile_current`), so it has no caller
/// there.
#[cfg(windows)]
pub fn data_root() -> Option<PathBuf> {
    emblem_store::data_root(emblem_store::Platform::Windows, |k| std::env::var_os(k))
}

/// Calls `on` (with why, in words) when the Mac is about to sleep or its screen locks, so the app
/// ends every agent session (ADR-010 decision 3, "Session lifetime"). The returned handle keeps
/// the observers; dropping it removes them.
#[cfg(target_os = "macos")]
pub fn watch_away(on: impl Fn(&'static str) + 'static) -> Option<Box<dyn std::any::Any>> {
    use emblem_sys_mac::away::{self, Away};
    let subscription = away::subscribe(move |why| {
        on(match why {
            Away::Sleep => "the Mac went to sleep",
            Away::Lock => "the screen locked",
        });
    });
    if !subscription.is_active() {
        return None;
    }
    let held: Box<dyn std::any::Any> = Box::new(subscription);
    Some(held)
}

/// Windows: the same, from the suspend notice and the session's lock (`emblem_sys_win::away`). `None`
/// when neither could be asked for.
#[cfg(windows)]
pub fn watch_away(on: impl Fn(&'static str) + 'static) -> Option<Box<dyn std::any::Any>> {
    use emblem_sys_win::away::{self, Away};
    let subscription = away::subscribe(move |why| {
        on(match why {
            Away::Sleep => "the PC went to sleep",
            Away::Lock => "the screen locked",
        });
    });
    if !subscription.is_active() {
        return None;
    }
    let held: Box<dyn std::any::Any> = Box::new(subscription);
    Some(held)
}

/// Who is on the other end of the script socket (ADR-010 decision 3), as a label for the approval
/// sheet: `{pid, path, signing}`, read from the socket's audit token (`emblem_sys_mac::peer`).
/// The Windows one is below.
#[cfg(target_os = "macos")]
pub fn peer_label(stream: &std::os::unix::net::UnixStream) -> Option<serde_json::Value> {
    Some(describe_peer(&emblem_sys_mac::peer::identify(stream)))
}

/// `peer_label`'s JSON for `peer`. The signature is a sentence: `signed <identifier> team <team>`,
/// `ad-hoc signed <identifier>` (a valid signature with no team: ad hoc, or the system's own),
/// `unsigned`, `invalid signature` or `unknown`. A missing pid or path is `null`.
#[cfg(target_os = "macos")]
fn describe_peer(peer: &emblem_sys_mac::peer::PeerIdentity) -> serde_json::Value {
    use emblem_sys_mac::peer::Signing;
    let signing = match &peer.signing {
        Signing::Signed { identifier, team } => {
            let identifier = identifier.as_deref().unwrap_or("(no identifier)");
            match team {
                Some(team) => format!("signed {identifier} team {team}"),
                None => format!("ad-hoc signed {identifier}"),
            }
        }
        Signing::Unsigned => "unsigned".to_owned(),
        Signing::Invalid => "invalid signature".to_owned(),
        Signing::Unknown => "unknown".to_owned(),
    };
    serde_json::json!({ "pid": peer.pid, "path": peer.path, "signing": signing })
}

/// Windows: the pipe's client, its executable and that file's Authenticode signature
/// (`emblem_sys_win::peer`), in the Mac's words: `signed <name on the certificate>` (a certificate
/// has no team), `unsigned`, `invalid signature` or `unknown`.
#[cfg(windows)]
pub fn peer_label(stream: &emblem_sys_win::pipe::PipeStream) -> Option<serde_json::Value> {
    use emblem_sys_win::peer::Signing;
    let peer = emblem_sys_win::peer::identify(stream);
    let signing = match peer.signing {
        Signing::Signed { subject } => {
            format!("signed {}", subject.as_deref().unwrap_or("(no name)"))
        }
        Signing::Unsigned => "unsigned".to_owned(),
        Signing::Invalid => "invalid signature".to_owned(),
        Signing::Unknown => "unknown".to_owned(),
    };
    Some(serde_json::json!({ "pid": peer.pid, "path": peer.path, "signing": signing }))
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use emblem_sys_mac::peer::{PeerIdentity, Signing};
    use serde_json::json;

    use super::describe_peer;

    fn with(signing: Signing) -> PeerIdentity {
        PeerIdentity {
            pid: Some(42),
            path: Some("/Applications/Agent.app/Contents/MacOS/agent".to_owned()),
            signing,
        }
    }

    #[test]
    fn the_peer_label_says_the_signature_in_words() {
        let signed = Signing::Signed {
            identifier: Some("com.example.agent".to_owned()),
            team: Some("ABCDE12345".to_owned()),
        };
        assert_eq!(
            describe_peer(&with(signed)),
            json!({
                "pid": 42,
                "path": "/Applications/Agent.app/Contents/MacOS/agent",
                "signing": "signed com.example.agent team ABCDE12345",
            })
        );
        let ad_hoc = Signing::Signed {
            identifier: Some("agent-5555".to_owned()),
            team: None,
        };
        assert_eq!(
            describe_peer(&with(ad_hoc))["signing"],
            "ad-hoc signed agent-5555"
        );
        assert_eq!(
            describe_peer(&with(Signing::Unsigned))["signing"],
            "unsigned"
        );
        assert_eq!(
            describe_peer(&with(Signing::Invalid))["signing"],
            "invalid signature"
        );
        assert_eq!(describe_peer(&with(Signing::Unknown))["signing"], "unknown");
        let nothing = PeerIdentity {
            pid: None,
            path: None,
            signing: Signing::Unknown,
        };
        assert_eq!(
            describe_peer(&nothing),
            json!({ "pid": null, "path": null, "signing": "unknown" })
        );
    }

    /// The label of a real socket: both ends of a pair are this test process.
    #[test]
    fn the_peer_label_of_a_socket_pair_is_this_process() {
        let (a, _b) = std::os::unix::net::UnixStream::pair().unwrap();
        let label = super::peer_label(&a).unwrap();
        assert_eq!(label["pid"], json!(std::process::id()));
        assert!(label["signing"].is_string());
    }
}
