//! `emblem-web-wk` (L5): `WebEngine` for macOS: `WKWebView`, content rule lists, user scripts,
//! extensions. `unsafe` is allowed here and in `emblem-sys-mac` only (ADR-002, R8): each `unsafe`
//! block has a `// SAFETY:` line directly above it, and every FFI callback goes through
//! `wk::guard` (R5).
//!
//! Layer rules: ADR-001 "Crate tree"; checked by `cargo xtask verify` (layers, unsafe).
//! L5 crates never depend on each other.
