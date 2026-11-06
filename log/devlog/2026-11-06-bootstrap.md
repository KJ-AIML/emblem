# 2026-11-06: bootstrap, the P1 scaffold

The Emblem workspace exists. It has the owner's gates in lint form (not yet in `xtask`), three ADRs, `AGENTS.md`, and eleven empty member crates. Branch `p0-p2`, on top of the P0 spike (`fe5ebda`). Task 1 of the P0 to P2 plan.

## What landed

- **Workspace.** `Cargo.toml` with `resolver = "3"`, members `crates/*`, `apps/*`, `xtask`, and `exclude = ["spikes/*"]` (the P0 spike keeps its own `[workspace]` and still resolves on its own). Edition 2024, `rust-version = "1.99"`, `license = "LicenseRef-Proprietary"`. `[workspace.dependencies]` holds the eight internal crates and nothing external; every later task adds to it.
- **Lints (gate file).** Copied from talvyn-mesh: `unsafe_code = "forbid"`, and clippy deny for `unwrap_used`, `expect_used`, `panic`, `todo`, `unimplemented`, `unreachable`, `dbg_macro`, `as_conversions`. The root `clippy.toml` allows unwrap, expect, panic and dbg in tests. `[profile.dev]` is Mesh's (`debug = "line-tables-only"`); there is no `panic = "abort"` anywhere.
- **Toolchain.** `rust-toolchain.toml`: `1.99.0`, `rustfmt` and `clippy`, profile `minimal`.
- **`deny.toml`.** Allows MIT, Apache-2.0, BSD-2/3-Clause, ISC, Unicode-3.0, Zlib and MPL-2.0; `[licenses.private] ignore = true` for our own crates; bans wildcards; sources limited to crates.io and Zed's git repo (for GPUI). Mesh has no `deny.toml`, so this one is written fresh. `cargo deny check licenses bans sources` passes (there are no external dependencies yet).
- **Crates.** `emblem-primitives` (L0), `-blueprint` (L1), `-domain` (L2), `-store` (L3), `-engine` (L4), `-sys-mac` and `-web-wk` (L5), `-testkit` (T), and the bins `apps/emblem`, `apps/emblem-bench`, `xtask`. Each library has its layer's doc comment. `xtask` is a stub: `cargo xtask` and `cargo xtask help` print usage and exit 0; any other command, `verify` included, says it is not built yet and exits 2. So `cargo xtask verify` does not pass until Task 2.
- **`.cargo/config.toml`** has Mesh's alias: `xtask = "run --package xtask --quiet --"`.
- **ADRs.** ADR-001 is a byte-for-byte copy of `sogd-ws/docs/emblem/2026-11-06-emblem-design.md` (checked with `cmp`; it includes the P0 correction to "Shortcuts while a page has focus"). ADR-002 (unsafe in two crates, SAFETY lines, the trampoline rule) and ADR-003 (`redb` over SQLite) are Accepted 2026-11-06, decided by the designer under the owner's delegation.
- **Other files.** `AGENTS.md` (43 lines), `README.md`, `THIRD_PARTY_NOTICES.md` (the Search MIT notice, copyright Office Commun, copied from `repos/Search/LICENSE`, plus a marker pair for the generated dependency section), `.gitignore` (extended with `*.profraw`, env files, editor and OS files), `.gitattributes` (`* text=auto eol=lf`).
- **Heli.** `heli target set emblem` from the `sogd-ws` root; `heli target show` reports `Target repo: emblem`.

## Checks

- `cargo build --workspace`: succeeds, no warnings.
- `cargo clippy --workspace --all-targets -- -D warnings`: succeeds, no warnings.
- `cargo fmt --all --check` and `cargo test --workspace` (no tests yet): clean.
- Lint probes, reverted: an `unsafe { 1 }` and an `Option::unwrap()` appended to `emblem-primitives` (forbid) and to `emblem-sys-mac` (deny) each fail clippy as errors. So the repeated clippy table in the two unsafe crates works.

## Decided by agent

- `[decided-by-agent]` **The two unsafe crates repeat the workspace lint tables.** The brief says each "sets `unsafe_code = "deny"` and inherits the clippy table". Cargo does not allow `[lints] workspace = true` next to any override (it fails with "cannot override `workspace.lints` in `lints`"; tried here). So `emblem-sys-mac` and `emblem-web-wk` list the clippy deny table in full beside `[lints.rust] unsafe_code = "deny"`. The root `Cargo.toml` and ADR-002 say to keep the three tables in step, and AGENTS.md counts them as gate files. A check in `xtask verify` that the three agree would remove the risk (Task 2 may want it).
- `[decided-by-agent]` **`deny.toml` is written to pass `licenses bans sources` now,** with the licence list from Task 3's brief already in it, plus `unused-allowed-license` and `unused-allowed-source` set to `allow` so an empty dependency tree gives no warnings. Task 3 may tighten it.
- `[decided-by-agent]` **No `[profile.release]` yet.** Mesh has only `[profile.dev]`. The 20 MB app-size budget will want `lto`, `strip` and `codegen-units = 1`; Task 19 measures first.
- `[decided-by-agent]` **No per-crate `clippy.toml` for L0 to L2.** Mesh has one that disallows file, env, time and thread APIs in its pure crates. Emblem's purity gate is a token scan in `xtask` (Task 2, as the plan says), so the root `clippy.toml` stays the only one.
- `[decided-by-agent]` **AGENTS.md uses "the owner"** where Mesh says "KJ", as the design and plan do.

## Still open

- `cargo xtask verify` is a stub and exits 2. Task 2 builds layers, purity, unsafe and tests. Until then the AGENTS.md loop's step 4 cannot pass; use the fmt and clippy commands from step 5.
- `THIRD_PARTY_NOTICES.md` has an empty generated section. Task 3 writes the generator from `cargo deny list -f tsv`.
- `CODEOWNERS`, `.github/**` and `scripts/**` do not exist; AGENTS.md already names them as gate files. Task 3.
- Nothing is pushed and the repo has no remote.
- The Metal Toolchain component is still missing on this Mac (from the P0 devlog); GPUI uses `runtime_shaders` until the owner installs it.
