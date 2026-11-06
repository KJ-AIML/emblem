//! `emblem-store` (L3): the only `redb` user. `ProfileTx` (profile isolation is the store's type),
//! migrations and the debounced writer. One file per profile; `compact()` after every clear
//! (ADR-003).
//!
//! Layer rules: ADR-001 "Crate tree"; checked by `cargo xtask verify` (layers).
