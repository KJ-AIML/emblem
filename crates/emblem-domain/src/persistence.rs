//! `Persistence`: may a tab, or an event about it, reach the disk? (R4)

/// Whether something may be written to the store. `Never` is what a private tab and a bench tab
/// carry, and what an event about an unknown tab gets: the store builds `Persisted<T>` only from
/// `Always`, so a `Never` event cannot be written by mistake.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Persistence {
    Always,
    Never,
}
