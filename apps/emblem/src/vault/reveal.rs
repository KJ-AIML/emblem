//! A password shown on the Passwords page (P4 decision 18): 15 s, then hidden. The secret lives
//! only here and goes when the page goes.
//!
//! P4 Task 0: nothing is shown (Stream A).

/// The password shown now, if any.
#[derive(Debug, Default)]
pub struct Reveal {}
