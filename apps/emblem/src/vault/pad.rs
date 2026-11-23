//! The passwords typed into the Passwords page (Add, Edit), held by the app under a `PadId` until
//! `vault.add` or `vault.edit` saves them, or `Effect::VaultDropPad` drops them (P4 decision 5).
//!
//! P4 Task 0: holds nothing (Stream A).

/// The pads of this run.
#[derive(Debug, Default)]
pub struct Pads {}
