//! The one error type of `emblem-sys-win` (mirrors `emblem-sys-mac::SysError`).

/// What can go wrong talking to Windows. The app maps every variant to `ErrorCode::Internal`
/// (or skips the feature, for `Unsupported`).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SysError {
    /// The OS lacks the call this needs, or this step is not implemented yet.
    #[error("not supported on this Windows build")]
    Unsupported,
    /// Win32 UI calls must run on the UI thread, and this was not.
    #[error("not on the main thread")]
    NotMainThread,
    /// The GPUI window has no Win32 HWND (yet).
    #[error("the window has no Win32 HWND: {0}")]
    NoNativeWindow(String),
    /// GPUI refused to open a window, or a window operation failed.
    #[error("could not open a window: {0}")]
    Window(String),
    /// A system call failed with this Win32 error code.
    #[error("system call {call} failed: error {errno}")]
    Os { call: &'static str, errno: i32 },
}

impl SysError {
    /// The last Win32 error (`GetLastError`), for the call that just failed.
    pub(crate) fn last_os(call: &'static str) -> SysError {
        SysError::Os {
            call,
            errno: std::io::Error::last_os_error().raw_os_error().unwrap_or(0),
        }
    }
}
