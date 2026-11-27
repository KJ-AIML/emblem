//! Windows Hello authentication contract (W5 implements `UserConsentVerifier`).

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthResult {
    Allowed,
    Denied,
    NotPossible,
}

pub fn prove(_reason: &str, done: impl FnOnce(AuthResult) + 'static) {
    done(AuthResult::NotPossible);
}
