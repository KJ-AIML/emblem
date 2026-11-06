//! `emblem-sys-mac` (L5): the macOS system layer: NSView hosting in GPUI windows, overlay windows,
//! memory pressure, keychain, Touch ID. `unsafe` is allowed here and in `emblem-web-wk` only
//! (ADR-002, R8): each `unsafe` block has a `// SAFETY:` line directly above it, and every FFI
//! callback goes through `trampoline::guard` (R5).
//!
//! Layer rules: ADR-001 "Crate tree"; checked by `cargo xtask verify` (layers, unsafe).
//! L5 crates never depend on each other.
