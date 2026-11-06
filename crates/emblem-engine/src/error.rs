//! `EngineError`: what `Engine::execute` returns and what `Host::reply` carries. A code from
//! `emblem_primitives::ErrorCode` plus a line for developers (never for users).
//!
//! Ported from `talvyn-mesh`'s `mesh-engine/src/error.rs`, which had one variant per failure; here
//! every failure is the same two fields, because `ErrorCode` already names the kind.

use emblem_primitives::{DisabledReason, ErrorCode};

use crate::command::CmdError;
use crate::ports::WebError;

/// A failure of one call. `message` is for developers and logs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EngineError {
    pub code: ErrorCode,
    pub message: String,
}

impl EngineError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    /// Params that do not match the command's schema (execute step 5). The message names the
    /// params path (`a.b[0]`) when there is one.
    pub(crate) fn bad_params(e: serde_path_to_error::Error<serde_json::Error>) -> Self {
        let path = e.path().to_string();
        let msg = e.into_inner().to_string();
        let message = if path == "." {
            format!("bad params: {msg}")
        } else {
            format!("bad params at {path}: {msg}")
        };
        Self::new(ErrorCode::BadParams, message)
    }
}

impl std::fmt::Display for EngineError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.message.is_empty() {
            f.write_str(self.code.as_str())
        } else {
            write!(f, "{}: {}", self.code, self.message)
        }
    }
}

impl std::error::Error for EngineError {}

impl From<CmdError> for EngineError {
    fn from(e: CmdError) -> Self {
        Self::new(e.code, e.message)
    }
}

impl From<WebError> for EngineError {
    fn from(e: WebError) -> Self {
        Self::new(ErrorCode::WebEngine, e.message)
    }
}

/// A command that is switched off right now (`Command::available`): the reason's own code.
impl From<DisabledReason> for EngineError {
    fn from(r: DisabledReason) -> Self {
        Self::new(r.code, r.message)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_error_keeps_its_code_and_message() {
        let e = EngineError::from(CmdError::new(ErrorCode::NotFound, "no tab 7"));
        assert_eq!(e.code, ErrorCode::NotFound);
        assert_eq!(e.message, "no tab 7");
    }

    #[test]
    fn a_web_error_is_a_web_engine_error() {
        let e = EngineError::from(WebError::new("view gone"));
        assert_eq!(e, EngineError::new(ErrorCode::WebEngine, "view gone"));
    }

    #[test]
    fn a_disabled_reason_keeps_its_code_and_line() {
        let r = DisabledReason {
            code: ErrorCode::Unavailable,
            message: "no kill switch",
        };
        let e = EngineError::from(r);
        assert_eq!(e.code, ErrorCode::Unavailable);
        assert_eq!(e.message, "no kill switch");
    }

    #[test]
    fn display_shows_the_wire_code_then_the_message() {
        let e = EngineError::new(ErrorCode::BadParams, "missing field `id`");
        assert_eq!(e.to_string(), "bad-params: missing field `id`");
        assert_eq!(
            EngineError::new(ErrorCode::Internal, "").to_string(),
            "internal"
        );
    }

    #[test]
    fn bad_params_names_the_path() {
        type P = std::collections::BTreeMap<String, Vec<u8>>;
        let v = serde_json::json!({ "n": [1, "x"] });
        let err = serde_path_to_error::deserialize::<_, P>(v).unwrap_err();
        let e = EngineError::bad_params(err);
        assert_eq!(e.code, ErrorCode::BadParams);
        assert!(
            e.message.starts_with("bad params at n[1]: "),
            "{}",
            e.message
        );

        let err = serde_path_to_error::deserialize::<_, P>(serde_json::json!(3)).unwrap_err();
        let e = EngineError::bad_params(err);
        assert!(e.message.starts_with("bad params: "), "{}", e.message);
    }
}
