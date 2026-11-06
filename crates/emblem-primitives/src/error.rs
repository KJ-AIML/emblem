//! `ErrorCode`: the one set of failure kinds every layer reports.

use std::fmt;

/// What went wrong, in a form a command, the script socket and the UI can all use.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ErrorCode {
    /// The parameters of a command are missing or malformed.
    BadParams,
    /// The thing a command names does not exist.
    NotFound,
    /// The surface that sent the command may not run it.
    SurfaceDenied,
    /// The command needs a user gesture and had none.
    GestureRequired,
    /// Not possible right now (a missing capability, a state that forbids it).
    Unavailable,
    /// The vault or a profile is locked.
    Locked,
    /// The store failed.
    Store,
    /// The web engine failed.
    WebEngine,
    /// A bug in Emblem.
    Internal,
}

impl ErrorCode {
    /// The code as it appears on the wire and in logs: kebab-case, stable.
    pub fn as_str(self) -> &'static str {
        match self {
            ErrorCode::BadParams => "bad-params",
            ErrorCode::NotFound => "not-found",
            ErrorCode::SurfaceDenied => "surface-denied",
            ErrorCode::GestureRequired => "gesture-required",
            ErrorCode::Unavailable => "unavailable",
            ErrorCode::Locked => "locked",
            ErrorCode::Store => "store",
            ErrorCode::WebEngine => "web-engine",
            ErrorCode::Internal => "internal",
        }
    }
}

impl fmt::Display for ErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Why a command is switched off right now: the code a caller would get, and a line a person
/// can read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DisabledReason {
    pub code: ErrorCode,
    pub message: &'static str,
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: [ErrorCode; 9] = [
        ErrorCode::BadParams,
        ErrorCode::NotFound,
        ErrorCode::SurfaceDenied,
        ErrorCode::GestureRequired,
        ErrorCode::Unavailable,
        ErrorCode::Locked,
        ErrorCode::Store,
        ErrorCode::WebEngine,
        ErrorCode::Internal,
    ];

    #[test]
    fn error_codes_are_kebab_case() {
        let got: Vec<&str> = ALL.iter().map(|c| c.as_str()).collect();
        assert_eq!(
            got,
            [
                "bad-params",
                "not-found",
                "surface-denied",
                "gesture-required",
                "unavailable",
                "locked",
                "store",
                "web-engine",
                "internal",
            ]
        );
    }

    #[test]
    fn disabled_reason_carries_code_and_message() {
        let r = DisabledReason {
            code: ErrorCode::Locked,
            message: "the vault is locked",
        };
        assert_eq!(r.code.as_str(), "locked");
        assert_eq!(r.message, "the vault is locked");
    }
}
