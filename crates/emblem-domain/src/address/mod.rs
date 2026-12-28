//! The address field's rules: what the person typed (`interpret`: go to a URL, search, or say
//! there is no such Emblem page), which suggestions to show under it (`rank`, over the `History`
//! and the open tabs) and how typed text is matched to them (`fuzzy`).
//!
//! Pure: it reads text and the history it is given, and builds URLs. It sends nothing anywhere;
//! the engine does that with the `Intent` it gets back.

pub mod fuzzy;
mod interpret;
mod rank;

pub use interpret::{Intent, MAX_PAGE_NAME_CHARS, interpret};
pub use rank::{
    MAX_SUGGESTIONS, Search, Suggestion, rank, search, site_completion, with_site_first,
};
