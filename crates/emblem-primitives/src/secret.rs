//! Secrets and the ids that stand for them (ADR-001 R3, F10; P4 decision 5).
//!
//! A `Secret` is a password in memory. It never enters the engine: state, events, effects, command
//! params and replies carry only a `LoginId` (a saved sign-in), a `HoldId` (a password a page sent,
//! held by the web engine) or a `PadId` (a password typed into the Passwords page, held by the
//! app). A `Username` may be shown and kept in state, but its `Debug` is redacted too, so a crash
//! report or a log line never pairs a site with an account.
//!
//! `Secret` is deliberately poor in traits. It is not `Clone`:
//!
//! ```compile_fail,E0599
//! use emblem_primitives::Secret;
//! let s = Secret::new("t4-pass".to_owned());
//! let _ = s.clone();
//! ```
//!
//! It is not `Serialize`:
//!
//! ```compile_fail,E0277
//! use emblem_primitives::Secret;
//! fn wants<T: serde::Serialize>(_: &T) {}
//! wants(&Secret::new("t4-pass".to_owned()));
//! ```
//!
//! And it is not `Display`:
//!
//! ```compile_fail,E0277
//! use emblem_primitives::Secret;
//! let s = Secret::new("t4-pass".to_owned());
//! let _ = format!("{s}");
//! ```

use std::fmt;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// A password in memory, for as short a time as possible (read, used, dropped).
///
/// `Drop` overwrites the bytes with zeros as a best effort: the compiler may have copied them
/// before (a move, a register, a freed reallocation), so this is a reduction, not a guarantee.
pub struct Secret(String);

impl Secret {
    pub fn new(s: String) -> Secret {
        Secret(s)
    }

    /// The text, to hand straight to the keychain, the pasteboard, the reveal view or a fill.
    pub fn expose(&self) -> &str {
        &self.0
    }

    /// Its length in bytes.
    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Whether both hold the same bytes, in time that depends only on the longer length (never on
    /// where the first difference is).
    pub fn same_as(&self, other: &Secret) -> bool {
        let a = self.0.as_bytes();
        let b = other.0.as_bytes();
        let mut diff = u8::from(a.len() != b.len());
        for i in 0..a.len().max(b.len()) {
            let x = a.get(i).copied().unwrap_or(0);
            let y = b.get(i).copied().unwrap_or(0);
            diff |= x ^ y;
        }
        std::hint::black_box(diff) == 0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(<redacted>)")
    }
}

impl Drop for Secret {
    fn drop(&mut self) {
        // Best effort, no `unsafe` (L0 forbids it): take the buffer, zero it, and keep the writes
        // from being optimised away.
        let mut bytes = std::mem::take(&mut self.0).into_bytes();
        bytes.fill(0);
        std::hint::black_box(&bytes);
    }
}

/// The most bytes a username may have.
pub const MAX_USERNAME_BYTES: usize = 512;

/// An account name on a site. It may be empty (a password-only sign-in: Search's lesson). Its
/// `Deserialize` goes through `Username::new` (a JSON value it refuses is an error that names no
/// value), so no serde path can build one that breaks its rules.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, JsonSchema)]
#[serde(transparent)]
pub struct Username(String);

impl<'de> Deserialize<'de> for Username {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Username, D::Error> {
        let text = String::deserialize(d)?;
        Username::new(&text).ok_or_else(|| {
            serde::de::Error::custom("a username is at most 512 bytes, with no control characters")
        })
    }
}

impl Username {
    /// Trimmed; `None` when longer than `MAX_USERNAME_BYTES` or holding a control character.
    pub fn new(s: &str) -> Option<Username> {
        let t = s.trim();
        if t.len() > MAX_USERNAME_BYTES || t.chars().any(char::is_control) {
            return None;
        }
        Some(Username(t.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl fmt::Debug for Username {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Username(<redacted>)")
    }
}

macro_rules! define_secret_ids {
    ($($(#[$doc:meta])* $name:ident),+ $(,)?) => {$(
        $(#[$doc])*
        #[derive(
            Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize,
            JsonSchema,
        )]
        #[serde(transparent)]
        pub struct $name(pub u64);

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{}", self.0)
            }
        }
    )+};
}

define_secret_ids! {
    /// One saved sign-in in the vault's index. Stable within a run: the same saved sign-in keeps
    /// its id across every reload of the index, and an id is never reused for another one (P4
    /// review M2: an open offer's ids must not come to name another site's account).
    LoginId,
    /// One password a page sent, held by the web engine (at most 5 minutes).
    HoldId,
    /// One password typed into the Passwords page, held by the app.
    PadId,
}

/// Where a secret to save waits: in the web engine (`Hold`) or the app (`Pad`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum SecretRef {
    Hold(HoldId),
    Pad(PadId),
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 200 strings: the empty one, ASCII, multi-byte (Thai, emoji, accents), long ones.
    fn samples() -> Vec<String> {
        let parts = [
            "",
            "a",
            "t4-pass",
            "รหัส",
            "🔑",
            "é",
            "Throwaway-Pass-1",
            " ",
            "x",
        ];
        let mut out = vec![String::new()];
        let mut seed: u64 = 0x9e37_79b9_7f4a_7c15;
        while out.len() < 200 {
            let mut s = String::new();
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            let n = seed % 12;
            for k in 0..n {
                let i = usize::try_from((seed >> (k * 4)) % 9).unwrap_or(0);
                s.push_str(parts.get(i).copied().unwrap_or("z"));
            }
            out.push(s);
        }
        out
    }

    #[test]
    fn secret_debug_never_shows_the_content() {
        for s in samples() {
            let shown = format!("{:?}", Secret::new(s.clone()));
            assert_eq!(shown, "Secret(<redacted>)");
            assert!(s.len() < 3 || !shown.contains(&s));
        }
    }

    #[test]
    fn username_debug_never_shows_the_content() {
        for s in samples() {
            let Some(u) = Username::new(&s) else { continue };
            let shown = format!("{u:?}");
            assert_eq!(shown, "Username(<redacted>)");
            let pretty = format!("{:#?}", Some(u.clone()));
            assert!(u.as_str().len() < 3 || !pretty.contains(u.as_str()));
        }
    }

    #[test]
    fn secret_exposes_and_compares() {
        let a = Secret::new("t4-pass".to_owned());
        assert_eq!(a.expose(), "t4-pass");
        assert_eq!(a.len(), 7);
        assert!(!a.is_empty());
        assert!(Secret::new(String::new()).is_empty());
        assert!(a.same_as(&Secret::new("t4-pass".to_owned())));
        assert!(!a.same_as(&Secret::new("t4-pasS".to_owned())));
        assert!(!a.same_as(&Secret::new("t4-pass1".to_owned())));
        assert!(!a.same_as(&Secret::new("t4-pas".to_owned())));
        assert!(!Secret::new(String::new()).same_as(&Secret::new("\0".to_owned())));
    }

    #[test]
    fn username_is_trimmed_and_checked() {
        assert_eq!(
            Username::new("  t4-user ")
                .map(|u| u.as_str().to_owned())
                .as_deref(),
            Some("t4-user")
        );
        assert!(Username::new("").is_some_and(|u| u.is_empty()));
        assert!(Username::new("a\u{7}b").is_none());
        assert!(Username::new(&"a".repeat(MAX_USERNAME_BYTES)).is_some());
        assert!(Username::new(&"a".repeat(MAX_USERNAME_BYTES + 1)).is_none());
    }

    /// V-L9: the serde boundary keeps `Username::new`'s rules (a JSON command param or a tracker in
    /// an event cannot build one that `new` refuses), and its error names no value.
    #[test]
    fn a_username_deserializes_only_through_new() {
        let long = format!("\"{}\"", "a".repeat(MAX_USERNAME_BYTES + 1));
        let err = serde_json::from_str::<Username>(&long)
            .map(|_| ())
            .unwrap_err();
        assert!(
            !err.to_string().contains("aaaa"),
            "the error names no value"
        );
        assert!(serde_json::from_str::<Username>(r#""t4\u0007user""#).is_err());
        assert!(serde_json::from_str::<Username>(r#""t4\nuser""#).is_err());
        let fine: Username = serde_json::from_str(r#"" t4-user ""#).unwrap();
        assert_eq!(fine.as_str(), "t4-user", "trimmed as `new` trims");
        let at_cap = format!("\"{}\"", "a".repeat(MAX_USERNAME_BYTES));
        assert!(serde_json::from_str::<Username>(&at_cap).is_ok());
        assert!(serde_json::from_str::<Username>("7").is_err());
    }

    #[test]
    fn ids_and_refs_serialize_plainly() -> Result<(), serde_json::Error> {
        assert_eq!(serde_json::to_string(&LoginId(7))?, "7");
        assert_eq!(serde_json::from_str::<HoldId>("8")?, HoldId(8));
        assert_eq!(serde_json::from_str::<PadId>("9")?, PadId(9));
        assert_eq!(LoginId(7).to_string(), "7");
        assert_eq!(
            serde_json::to_string(&SecretRef::Hold(HoldId(3)))?,
            r#"{"hold":3}"#
        );
        assert_eq!(
            serde_json::from_str::<SecretRef>(r#"{"pad":4}"#)?,
            SecretRef::Pad(PadId(4))
        );
        assert_eq!(
            serde_json::to_string(&Username::new("t4-user"))?,
            r#""t4-user""#
        );
        Ok(())
    }
}
