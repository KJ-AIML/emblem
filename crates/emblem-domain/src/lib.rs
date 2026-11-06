//! `emblem-domain` (L2): the browser's rules as pure data and functions: tabs (lifecycle, order,
//! drop) < session < address (interpret, rank) < shield (lists to IR) < curtain < history <
//! bookmarks < downloads < vault (offers) < reader < crx < spaces.
//!
//! Layer rules: ADR-001 "Crate tree"; checked by `cargo xtask verify` (layers, purity).
//! Pure crate: no IO, no wall clock, no threads, no tokio, no redb, no gpui, no objc2.
