#![cfg(windows)]
//! `emblem-sys-win` (L5): the Windows system layer (ADR-007).
//!
//! Layer rules: ADR-001 "Crate tree", ADR-007; checked by `cargo xtask verify` (`layers`, `unsafe`).
//! L5 crates never depend on each other.

pub mod trampoline;
