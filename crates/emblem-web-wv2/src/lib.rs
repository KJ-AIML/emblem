#![cfg(windows)]
//! `emblem-web-wv2` (L5): the Windows web engine (`WebEngine`) over WebView2 (ADR-007).
//!
//! Layer rules: ADR-001 "Crate tree", ADR-007; checked by `cargo xtask verify` (`layers`, `unsafe`).
//! L5 crates never depend on each other.

pub mod wv;
