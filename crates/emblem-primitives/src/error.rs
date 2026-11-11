//! `ErrorCode`: the one set of failure kinds every layer reports.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::fmt;

/// What went wrong, in a form a command, the script socket and the UI can all use. On the wire
/// it is the string `as_str` returns; a test keeps the two in step.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "kebab-case")]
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
    /// A wait ran out of time before what it waited for happened (`tab.wait`).
    Timeout,
    /// A bug in Emblem.
    Internal,
    /// R2: the request's purpose does not allow this URL (`emblem-net`'s allow-list).
    EgressDenied,
    /// The script socket is at one of its caps: too many connections, or too many requests
    /// waiting for an answer. Nothing was run; try again later.
    Busy,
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
            ErrorCode::Timeout => "timeout",
            ErrorCode::Internal => "internal",
            ErrorCode::EgressDenied => "egress-denied",
            ErrorCode::Busy => "busy",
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

    const ALL: [ErrorCode; 12] = [
        ErrorCode::BadParams,
        ErrorCode::NotFound,
        ErrorCode::SurfaceDenied,
        ErrorCode::GestureRequired,
        ErrorCode::Unavailable,
        ErrorCode::Locked,
        ErrorCode::Store,
        ErrorCode::WebEngine,
        ErrorCode::Timeout,
        ErrorCode::Internal,
        ErrorCode::EgressDenied,
        ErrorCode::Busy,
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
                "timeout",
                "internal",
                "egress-denied",
                "busy",
            ]
        );
    }

    #[test]
    fn error_codes_serialize_as_their_kebab_case_string() {
        for code in ALL {
            let json = serde_json::to_value(code).unwrap();
            assert_eq!(json, serde_json::Value::String(code.as_str().to_owned()));
            let back: ErrorCode = serde_json::from_value(json).unwrap();
            assert_eq!(back, code);
        }
    }

    #[test]
    fn unknown_error_code_string_is_an_error() {
        for text in [
            r#""BadParams""#,
            r#""bad_params""#,
            r#""nope""#,
            r#""""#,
            "3",
        ] {
            assert!(serde_json::from_str::<ErrorCode>(text).is_err(), "{text}");
        }
    }

    #[test]
    fn error_code_schema_lists_every_string() {
        let schema = serde_json::to_value(schemars::schema_for!(ErrorCode)).unwrap();
        let text = schema.to_string();
        for code in ALL {
            assert!(text.contains(&format!("\"{}\"", code.as_str())), "{code}");
        }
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
