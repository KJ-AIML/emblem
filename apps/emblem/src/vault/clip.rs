//! A copied password waiting to be cleared (P4 decision 17): one one-shot timer at 90 s that
//! clears the clipboard only if its change count is unchanged (`emblem_domain::vault::clip`). No
//! copy, no timer.
//!
//! P4 Task 0: nothing waits (Stream A).

/// The copy waiting to be cleared, if any.
#[derive(Debug, Default)]
pub struct Clip {}
