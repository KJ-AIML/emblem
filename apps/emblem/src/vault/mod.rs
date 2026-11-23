//! The app's half of the vault (P4): where passwords are kept for this world (`backend`), what the
//! app does for each vault effect (`effects::run`), and the secrets it holds for a moment: the
//! passwords typed into the Passwords page (`pad`), a copy waiting to be cleared (`clip`), a
//! password shown on the page (`reveal`), an import in flight (`import`).
//!
//! The engine never sees a secret: it names them by `LoginId`, `HoldId` and `PadId`, and the app
//! resolves those ids here, off the main thread, straight to the keychain, the pasteboard, the
//! reveal view or a fill.
//!
//! P4 Task 0: the shape; nothing here does anything (Stream A).

pub mod backend;
pub mod clip;
pub mod effects;
pub mod import;
pub mod pad;
pub mod reveal;
