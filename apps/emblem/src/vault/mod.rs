//! The app's half of the vault (P4): where passwords are kept for this world (`backend`), what the
//! app does for each vault effect (`effects::run`), and the secrets it holds for a moment: the
//! passwords typed into the Passwords page (`pad`), a copy waiting to be cleared (`clip`), a
//! password shown on the page (`reveal`), an import in flight (`import`).
//!
//! The engine never sees a secret: it names them by `LoginId`, `HoldId` and `PadId`, and the app
//! resolves those ids here, off the main thread, straight to the keychain, the pasteboard, the
//! reveal view or a fill.
//!
//! `effects::Keeper` decides what each effect does and holds the vault's app-side state;
//! `effects::run` drives it on GPUI (store calls on the background executor, answers to the engine
//! through the internal commands). The Passwords page finds the keeper through
//! `effects::VaultCtx::find`.

pub mod backend;
pub mod clip;
pub mod effects;
pub mod import;
pub mod pad;
pub mod reveal;

#[cfg(test)]
mod seam_tests;
#[cfg(test)]
mod tests;
