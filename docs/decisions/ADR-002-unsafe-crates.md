# ADR-002: Unsafe code lives in two crates (R8)

- **Status:** Accepted 2026-11-06
- **Date:** 2026-11-06
- **Decided by:** the designer, under the owner's delegation ("up to your call", ADR-001 section 5). The owner may overturn it.
- **Changes:** one line of the owner's baseline (talvyn-crm-archetype, talvyn-mesh): `unsafe_code = "forbid"` in every crate. ADR-001 section 5 ("What doesn't carry over") and rule R8 name this ADR. Everything else in ADR-001 stands.

Labels as in ADR-001: **[call]** is the designer's choice, open to change.

## Context

Mesh forbids `unsafe` everywhere, and the rule works: no crate can contain memory-unsafe code, so a reviewer never has to look for it. Emblem cannot keep the rule whole. Hosting a `WKWebView` as a child view of a GPUI window, placing an overlay window, reading the keychain and listening for memory pressure are Objective-C and C calls. `objc2` exposes many of them as `unsafe fn`, and a delegate or a block that the system calls back into is `extern` code by nature. There is no safe wrapper to depend on for this, and ADR-001 says we write the child-view hosting ourselves.

## Decision [call]

1. `unsafe_code = "forbid"` stays in `[workspace.lints.rust]` and applies to every crate except two.
2. **Exactly two crates may hold `unsafe`:** `emblem-sys-mac` (NSView hosting, overlay windows, memory pressure, keychain, Touch ID) and `emblem-web-wk` (`WKWebView`, content rule lists, user scripts). Each sets `[lints.rust] unsafe_code = "deny"` in its own `Cargo.toml`. A module that needs `unsafe` says `#![allow(unsafe_code)]`; no other `allow` of this lint is acceptable anywhere.
3. **Every `unsafe` block, `unsafe fn` and `unsafe impl` has a `// SAFETY:` line directly above it.** The line says why the call is sound here: which invariant holds (main thread, the object is alive, the pointer is non-null) and where it is established.
4. **The trampoline rule (R5).** A panic that unwinds across an FFI boundary aborts the process, and "never crash" is a rule of this project. So every FFI callback (an `extern "C" fn`, an objc2 delegate method, a `block2::RcBlock` body, a GPUI callback into our code) starts with one guard that runs the body under `catch_unwind` and turns a panic into an `Internal` event. The guard is `trampoline::guard` in `emblem-sys-mac` and `wk::guard` in `emblem-web-wk`: L5 crates never depend on each other (ADR-001), so each has its own, with the same contract.
5. **Later platform crates join by a new ADR.** `emblem-sys-win`, `emblem-sys-linux`, `emblem-web-wv2` and `emblem-web-wpe` (P7, P8) match R8's `emblem-sys-*` and `emblem-web-*`. Each is added to the allow-list in the commit that creates it, with an ADR that supersedes this list. Until then the list is these two.
6. **The gate.** `xtask verify[unsafe]` (Task 2) checks three things: `unsafe` appears only in the allow-listed crates, every `unsafe` has its `SAFETY:` line, and every `extern "C" fn` and `RcBlock::new(` closure starts with the guard. `xtask verify[layers]` keeps `gpui` and `objc2*` out of every other crate. The rule that `allow(unsafe_code)` appears only in these two crates is held by review: a new `#[allow(` is a gate edit (AGENTS.md).

## What `forbid` protects, and what this keeps

`forbid` is stronger than `deny`: a crate cannot lower it with `#[allow]`. What it buys is that memory safety is audited in a short, known list instead of everywhere. This ADR keeps that: the list is two crates, the lint is still `deny` there (so each use of `unsafe` is an explicit, local `allow`, visible in review), and the gate turns "somebody must remember to check" into a failing build. The cost is that these two crates lose `forbid`'s guarantee against `allow`; the gate's allow-list covers that.

## Mechanics

- Cargo does not allow `[lints] workspace = true` next to a local override. So `emblem-sys-mac` and `emblem-web-wk` cannot inherit the workspace tables and then lower one lint. They repeat the workspace's lint tables in full, with `unsafe_code = "deny"` in place of `"forbid"`. The clippy deny lints (`unwrap_used`, `expect_used`, `panic`, `todo`, `unimplemented`, `unreachable`, `dbg_macro`, `as_conversions`) are the same. Three tables are kept in step by hand: the root `Cargo.toml` and the two crates. All three are gate files.
- The root `clippy.toml` (tests may unwrap) applies to both crates unchanged.

## Alternatives considered

- **`forbid` everywhere, with an FFI process or a C shim.** A helper process that owns the web views would keep Rust `unsafe`-free but adds an IPC hop and about the memory of a second process, against anti-goal 1. A C or Objective-C shim only moves the `unsafe` out of Rust's reach, where nothing audits it.
- **A third-party safe wrapper for hosting views in GPUI.** None exists that fits (ADR-001 names GPUI Kit's `gpui-webview` and GPUI Box's `platform_view` as prior art to study, not dependencies).
- **`unsafe` allowed in `apps/emblem` too.** Rejected: the app is views only, and every action is `Engine::execute`. Keeping it `forbid` keeps the unsafe surface at the edge.

## Consequences

- Any change to the allow-list is an ADR and an owner decision, not a lint edit.
- A new FFI callback is a two-line addition (`guard` plus a `SAFETY:` line), and forgetting either fails `xtask verify`.
- The spike in `spikes/p0-host/` is not a workspace member and is not held to this ADR; its code is reference for Tasks 15 and 16.
