//! The one error type of this crate.

/// What can go wrong talking to the OS. The app maps every variant to `ErrorCode::Internal`
/// (or skips the feature, for `Unsupported`).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SysError {
    /// The OS lacks the call this needs (a private symbol that is absent on this macOS).
    #[error("not supported on this macOS")]
    Unsupported,
    /// AppKit must be called on the main thread, and this was not.
    #[error("not on the main thread")]
    NotMainThread,
    /// The GPUI window has no AppKit view or window (yet).
    #[error("the window has no AppKit view: {0}")]
    NoNativeWindow(String),
    /// GPUI refused to open a window.
    #[error("could not open a window: {0}")]
    Window(String),
    /// A system call failed with this `errno`.
    #[error("system call {call} failed: errno {errno}")]
    Os { call: &'static str, errno: i32 },
}

impl SysError {
    /// The last `errno`, for the call that just failed.
    pub(crate) fn last_os(call: &'static str) -> SysError {
        SysError::Os {
            call,
            errno: std::io::Error::last_os_error().raw_os_error().unwrap_or(0),
        }
    }
}
