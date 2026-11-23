//! The Passwords page's lists (P4 decision 19): search, and the list by site.
//!
//! P4 Task 0: both answer nothing (Stream B).

use emblem_primitives::LoginId;

use super::{Kept, Site};

/// The saved sign-ins whose site or username contains `query` (case-insensitive).
pub fn filter(_kept: &[Kept], _query: &str) -> Vec<LoginId> {
    vec![]
}

/// The saved sign-ins grouped by site.
pub fn by_site(_kept: &[Kept]) -> Vec<(Site, Vec<LoginId>)> {
    vec![]
}
