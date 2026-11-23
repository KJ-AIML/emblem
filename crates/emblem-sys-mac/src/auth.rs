//! Touch ID, the watch or the Mac's password (P4 decision 4): `LAContext` with
//! `deviceOwnerAuthentication`, asked for every reveal and every copy, with no reuse window. A Mac
//! that cannot evaluate the policy is refused (`NotPossible`). The reply block goes through
//! `trampoline::guard` (R5).
//!
//! Never called by a test or a test world: those use `EMBLEM_TEST_AUTH` (default deny).
//!
//! P4 Task 0: no sheet; `done` gets `NotPossible` at once (Stream A).

/// What the person answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthResult {
    Allowed,
    Denied,
    /// The Mac cannot ask (no login password, no LocalAuthentication).
    NotPossible,
}

/// Asks the person to prove it is them, saying `reason`; `done` runs on the main thread with the
/// answer. Task 0: `NotPossible`, at once.
pub fn prove(_reason: &str, done: impl FnOnce(AuthResult) + 'static) {
    done(AuthResult::NotPossible);
}
