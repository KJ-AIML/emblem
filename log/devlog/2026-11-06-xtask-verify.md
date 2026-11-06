# 2026-11-06: `cargo xtask verify`, the first four gates

`cargo xtask verify` runs `layers`, `purity`, `unsafe`, `tests`, and `commands-complete` (skipped). It exits 0 when all pass, 1 when a gate fails, 2 on bad usage. Task 2 of the P0 to P2 plan. Ported from `talvyn-mesh/xtask` (read and adapted, never depended on).

## What landed

- **`layers`** (`xtask/src/layers.rs`). `TABLE` (the eleven crates and their class), `RESTRICTED` (dependency, allowed crates, reason), `check(&Model)`, `from_metadata` (`cargo metadata --no-deps --locked`). An unregistered crate, a dependency on the same or a higher layer, `emblem-testkit` outside `[dev-dependencies]`, and any restricted dependency are findings. Extra rule: L5 crates never depend on each other (its own finding, with the `SurfaceId` hint). `xtask` is exempt.
- **`purity`** (`purity.rs`). A token scan of `src/` in `emblem-primitives`, `-blueprint` and `-domain` for `std::fs`, `net`, `process`, `thread`, `time::SystemTime`, `time::Instant` (use trees, renames and globs expanded), `Instant::now` / `SystemTime::now` by name, and the crates `tokio`, `redb`, `gpui`, `objc2*`.
- **`unsafe`** (`unsafe_gate.rs`). Four checks: `unsafe` only in `emblem-sys-mac` and `emblem-web-wk`; a `// SAFETY:` line above every `unsafe` block, fn, impl, trait and extern block; the guard rule (R5); and the lint-table check (rulings A and B below).
- **`tests`**: `cargo test --workspace --locked`, nothing excluded. **`commands-complete`**: prints `commands-complete skipped: until Task 12` and passes.
- **`lex.rs`**: a small Rust lexer (identifiers, strings, `::`, comments set aside with their lines) shared by `purity` and `unsafe`, so `unsafe` or `std::fs` inside a comment or a string is not a finding.
- **Ruling B:** `undocumented_unsafe_blocks = "deny"` added to the clippy tables of `emblem-sys-mac` and `emblem-web-wk`.
- `README.md`: the `cargo xtask verify` line no longer says "stub".

## Numbers

- `cargo test -p xtask`: 63 tests, all pass. Four mutations of the rules (prefix match of `objc2*`, the SAFETY check, the L5 sibling rule, the glob rule in `purity`) each made 1 to 5 tests fail.
- Negative runs on the real tree, reverted: `use std::{fs, time::Instant}` and `std::thread::spawn` in `emblem-domain`; `unsafe` and `extern "C" fn` in `emblem-engine`; a bare `unsafe`, an unguarded `extern "C" fn` and `RcBlock::new` in `emblem-sys-mac`; a wrong guard in `emblem-web-wk`; domain to store, web-wk to sys-mac and engine to testkit as normal dependencies. Each failed its gate with a location and a `fix:` line. With the missing lint line, the `unsafe` gate also failed before ruling B was applied.
- xtask now has two external dependencies, `serde_json` and `toml` (12 crates in all, including their own).

## Decided by agent

- `[decided-by-agent]` **`toml` as a second xtask dependency** (features `parse`, `display`, `serde`). The lint-table check must read three manifests; a hand parser would miss sub-table forms (`[lints.clippy.x] level = "deny"`) and inline tables. Mesh uses `toml` too.
- `[decided-by-agent]` **The SAFETY rule reads the comment block above, not only the line above.** A run of consecutive comment-only `//` lines that ends on the line above the `unsafe` keyword and holds a line starting `SAFETY:`. ADR-002 says "directly above"; the spike writes multi-line justifications, and a strict one-line rule would force them into one line. It also accepts the comment block ending directly above the statement or item that holds the `unsafe` (above the `let` when rustfmt puts `unsafe { .. }` on the next line; above an attribute that sits above `unsafe fn` / `unsafe impl`), which is what clippy's `undocumented_unsafe_blocks` accepts; every `unsafe` site of the P0 spike passes. A blank line, an unrelated statement in between, a `/* */` comment or a trailing comment still does not count.
- `[decided-by-agent]` **`unsafe trait` and `unsafe extern "C" { }` blocks also need a SAFETY line**, besides the block, fn and impl that ADR-002 names. `#[unsafe(no_mangle)]` and `unsafe fn(...)` pointer types are not unsafe code and are exempt.
- `[decided-by-agent]` **The guard rule covers every `extern "<abi>" fn` item with a body whose ABI is not `"Rust"`** (so `"C-unwind"` and `"system"` too), and accepts a leading `crate::`. In a crate without a guard (everything but the two unsafe crates) an `extern` callback is a finding.
- `[decided-by-agent]` **The walker skips only build output:** a `target/` directly beside a `Cargo.toml`, and `.git` under the repo root. A module directory named `target` deeper in a crate is scanned.
- `[decided-by-agent]` **`purity` scans `src/` only**, inline `#[cfg(test)]` modules included; integration tests under `tests/` may read fixtures.
- `[decided-by-agent]` **The `purity` gate does not run clippy** (Mesh's does). The brief lists a token scan only; clippy stays a separate step of the agent loop (AGENTS.md step 5) and of CI.
- `[decided-by-agent]` **Output format:** summary lines are `layers ok` and `commands-complete skipped: until Task 12` as the brief says; findings keep Mesh's `verify[gate] FAIL <location>  <what>` / `  fix: ...`.
- `[decided-by-agent]` **`tokio`'s allow-list is explicit** (engine, both L5 crates, testkit, both bins); a test ties it to `TABLE`, so a new crate cannot be forgotten. `emblem-net` is in a test-only `PLANNED` row until it exists. Restricted names are exact except `objc2*`; `block2`, `hyper-*` and `curl-sys` are not restricted.
- `[decided-by-agent]` **The check on the root table is `unsafe_code = "forbid"`**, in addition to the two repeats (ruling A names only the repeats).

## Still open

- The guard rule sees `extern ... fn` and `RcBlock::new(` only. objc2 `define_class!` methods (`#[unsafe(method(...))]`, as in the spike), `block2::StackBlock` and GPUI callbacks are not checked; ADR-002 item 4 lists them. Tasks 15 and 16 review them by hand, or the rule grows (a gate edit for the owner).
- Nothing checks that every other crate has `[lints] workspace = true`; a crate that left it out would have no deny lints. The `unsafe` source scan would still catch `unsafe`.
- ADR-001's P1 exit line says "layers, purity, unsafe, egress and commands-complete"; the plan has no `egress` gate. Today `layers` bars the HTTP crates from every crate.
- The comment above `[workspace.lints.clippy]` in the root `Cargo.toml` still says the two crates repeat the table "with `unsafe_code = "deny"`"; it does not mention `undocumented_unsafe_blocks`. The root file is the owner's; the two crates' comments say it.
- `commands-complete` is skipped until Task 12.
