# AGENTS.md: guide for AI agents (Emblem)

Emblem is a light, fast macOS browser in Rust: GPUI draws the window, WKWebView pages are hosted as native child views. It follows the owner's layered-crate architecture. Read this file first. If it disagrees with `docs/decisions/ADR-*.md`, the ADR wins. The owner owns the ADRs and the gate files.

## 1. Agent loop (in this order, every task)
1. Read this file and the "Still open" section of the latest entry in `log/devlog/` (files are `YYYY-MM-DD-<slug>.md`; the latest sorts last by name).
2. Read the task you were given and the ADR-001 section it cites. For any change to shared code or to a feature that exists on both platforms, read `docs/emblem/parity-mac-windows.md`: its rules apply to every issue and PR (say what the other platform does; a new difference gets a registry entry; an OS branch in shared code gets a row in `docs/emblem/parity-sites.txt`, which the `parity` gate checks).
3. Write the test first, then the code. The tree must build at every step.
4. Run `cargo xtask verify` and fix what it reports.
5. Before you finish: `cargo fmt --all`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo xtask verify`.
6. Write a new devlog file `log/devlog/YYYY-MM-DD-<slug>.md`: what landed, numbers, `[decided-by-agent]` calls, "Still open". One file per entry, then commit.
7. Do not edit an Accepted ADR. Propose a new `docs/decisions/ADR-NNN-<slug>.md` (status Proposed). Work on a branch; the owner merges to `main`.

## 2. Crate map
```text
crates/
  L0 emblem-primitives  typed ids, SiteUrl, ErrorCode, Clock                          (pure)
  L1 emblem-blueprint   settings schema + defaults, feature flags, keymap, budgets    (pure)
  L2 emblem-domain      tabs < session < address < shield < ... history, bookmarks, vault offers   (pure)
  L3 emblem-store       the only redb user: ProfileTx, a profile format stamp (no migrations yet), the debounced writer
  L4 emblem-engine      Command trait, Registry, Engine::execute, surfaces, ports (traits only)
  L5 emblem-sys-mac     NSView hosting in GPUI windows, overlays, memory pressure, keychain   (unsafe allowed)
  L5 emblem-web-wk      WebEngine for macOS: WKWebView, rule lists, user scripts              (unsafe allowed)
  L5 emblem-net         the only crate that opens a connection: Purpose + host rule (R2), NetWorker
  T  emblem-testkit     fake engine, fake clock, fake vault, panic hunt (dev-dependency only)
apps/  emblem (GPUI app: views only, every action is Engine::execute)   emblem-bench (script-socket CLI)
xtask/ verify gates     docs/decisions/ ADRs     log/devlog/ work log     spikes/ (standalone, not in the workspace)
```
A crate may use only the crates above it; L5 crates never depend on each other. `redb` is for emblem-store; `gpui` for apps/emblem and emblem-sys-mac; `objc2*` for emblem-sys-mac and emblem-web-wk; HTTP clients and TLS stacks (`ureq`, `rustls*`, `native-tls`, ...) for emblem-net only. L0-L2 use no `tokio`, `std::fs`/`net`/`process`/`thread`, `SystemTime`/`Instant`, `redb`, `gpui` or `objc2`.

## 3. Golden rules (ADR-001 section 4)
- **R1 Memory has a budget:** every tab is in exactly one `Lifecycle` state; only `emblem-engine` creates web views, and only for Active/Background tabs.
- **R2 The network is an allow-list:** only `emblem-net` opens a connection; every request names a purpose with a fixed host rule (`ErrorCode::EgressDenied` otherwise).
- **R3 Secrets stay with the person:** vault commands are `Surfaces::UI` only; revealing or copying a password needs Touch ID or the password.
- **R4 Private means nothing on disk:** private-tab events carry `Persistence::Never`; the store accepts only `Persisted<T>`, which cannot be built from them.
- **R5 Never crash:** `Engine::execute` runs each command under `catch_unwind`; every FFI callback goes through the trampoline guard; a crashed page gets one automatic reload, never a loop.
- **R6 New things are off until turned on:** every feature beyond the core has a blueprint flag defaulting to `false` and a Settings switch.
- **R7 Nothing fills itself:** the vault only offers; filling needs a `UserGesture` token that only the UI surface can construct.
- **R8 Unsafe lives in one place per OS:** `unsafe_code = "forbid"` except `emblem-sys-mac` and `emblem-web-wk` (`deny`), each `unsafe` with a `// SAFETY:` line above it (ADR-002).
- **R9 A test run never touches a real profile:** a build from `target/`, or `--world NAME`, gets its own profile folder, settings and data stores; a debug build without `--world` is world `dev`. The bench's bundle (`target/bench/Emblem.app`) has its own bundle id, `app.emblem.Emblem.bench`, so it shares no caches, WebKit data or defaults with a real install.
- **Commands do no I/O:** they return events and effects; the engine applies effects through ports. Command ids are `<entity>.<verb>`: one dot, camelCase verb, no underscore.
- **Never crash, lints:** deny `unwrap_used`, `expect_used`, `panic`, `todo`, `unimplemented`, `unreachable`, `dbg_macro`, `as_conversions`; never `panic = "abort"`.
- **Boring Rust:** edition 2024, toolchain `1.99.0`, no `tokio` in L0-L3. Env prefix `EMBLEM_`; bundle id `app.emblem.Emblem` (the bench's: `app.emblem.Emblem.bench`).
- **Never edit a gate to make yourself pass:** `xtask/**`, the lint tables in `Cargo.toml` (and the two repeats in emblem-sys-mac and emblem-web-wk), `clippy.toml`, `deny.toml`, `.github/**`, `scripts/**`, `docs/decisions/**`, any new `#[allow(` (the `unsafe_code` allow in the two unsafe crates is the one exception). Production releases, signing keys and real-profile deletes are for humans only.
