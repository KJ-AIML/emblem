//! `emblem-primitives` (L0): typed ids (`TabId`, `WindowId`, `SpaceId`, `ProfileId`), `SiteUrl`,
//! `ErrorCode`, `Clock`.
//!
//! Layer rules: ADR-001 "Crate tree"; checked by `cargo xtask verify` (layers, purity).
//! Pure crate: no IO, no wall clock, no threads, no tokio.
