# Emblem

A desktop web browser written in Rust. GPUI draws the window; pages are shown by the system's own web engine (WKWebView on macOS), hosted as native child views. The aim is a browser that is lighter on CPU and memory than the ones in daily use, with one field, quiet tabs, ads blocked before load and passwords in the keychain.

macOS comes first. Windows (WebView2) and Linux (WPE WebKit) follow behind the same `WebEngine` port.

**Status:** P1 Foundation, scaffold. The workspace builds, but nothing runs yet. The P0 spike (`spikes/p0-host/`) showed that GPUI can host a `WKWebView` with an overlay window and menu shortcuts; its devlog is in `log/devlog/2026-11-06-p0-spike.md`.

## Where to read

- `docs/decisions/ADR-001-emblem-design.md`: the design (intent, features, rules R1-R9, crate tree, build order).
- `docs/decisions/ADR-002-unsafe-crates.md`: why two crates may hold `unsafe`.
- `docs/decisions/ADR-003-store-redb.md`: why the store is `redb`.
- `AGENTS.md`: the rules for working in this repo.
- `log/devlog/`: one file per piece of work, newest last.

## Build and test

The toolchain is pinned in `rust-toolchain.toml` (Rust 1.99.0, edition 2024); `rustup` installs it on the first `cargo` call. macOS is the only supported platform for now.

```sh
cargo build --workspace
cargo test --workspace
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings
cargo xtask verify        # the repo's gates: layers, never-abort, purity, unsafe, tests, commands-complete
```

`scripts/ci-local.sh` runs all of that plus the licence check (`cargo deny check licenses bans`, needs `cargo install --locked cargo-deny`) and the notices check. It is the gate until the repo has a remote. Turn on the pre-push hook, which runs it, once per clone:

```sh
git config core.hooksPath scripts/git-hooks
```

After a dependency change, run `scripts/notices.sh` to regenerate the table in `THIRD_PARTY_NOTICES.md`.

The P0 spike is a standalone project, outside the workspace:

```sh
cd spikes/p0-host
cargo run -- --selftest
```

GPUI's shaders compile at launch in the spike because the Metal Toolchain component is not installed on the build machine (`xcodebuild -downloadComponent MetalToolchain` installs it). A release build needs it.

## Install

```sh
cargo xtask bundle          # builds the release app and writes dist/Emblem.app, signed
```

To install it, quit Emblem if it is running, move the old `/Applications/Emblem.app` to the Trash, then copy the new one with `ditto` (not `cp -R` over an app that may be running):

```sh
ditto dist/Emblem.app /Applications/Emblem.app
```

`cargo xtask bundle` checks the signature and that the bundle is within the 20 MB size budget (megabytes of 2^20 bytes, about 5% looser than the Finder's), and fails if it is not. Add `--smoke` to also start the bundle once in a throwaway test world and check that it answers; it never touches your real profile.

An app started from `/Applications` uses your real profile, and so does `dist/Emblem.app` opened in place: neither is under `target/`. An app started from `target/`, or with `--world NAME`, uses a test profile of its own. To try the bundle without touching your profile, run `dist/Emblem.app/Contents/MacOS/emblem --world NAME`.

Emblem is not notarised. A copy you built yourself has no quarantine flag and opens directly. A copy that came from somewhere else (downloaded, AirDropped) is blocked on its first launch, and on macOS 15 and later right-click > Open no longer gets past that: open System Settings > Privacy & Security, scroll to the message about Emblem, click Open Anyway and confirm.

By default the app is signed ad-hoc, which changes with every build, so macOS asks again for keychain access after a rebuild. `cargo xtask sign-setup` prints the steps to make a local code-signing identity in Keychain Access, once; then `cargo xtask bundle --identity "Emblem Local Signing"` signs with it and the keychain items stay readable across builds. It only prints: it runs nothing and touches no keychain.

Updates are off in this build: the update feed address and the signing key in the blueprint are empty until the owner fills them, and then Emblem checks once a day, stages a signed update, and swaps it in the next time it is opened, never mid-session. `docs/emblem/updates.md` is the owner's runbook (make the key, fill the constants, build and sign a release, roll back by hand).

## Layout

```text
crates/   emblem-primitives, -blueprint, -domain (pure) < -store < -engine < -sys-mac, -web-wk;  emblem-testkit
apps/     emblem (the GPUI app), emblem-bench (script-socket CLI), emblem-mcp (MCP server on the script socket, test worlds only)
xtask/    the gates, the bench, the app bundle (`cargo xtask bundle`)
spikes/   throwaway experiments, not workspace members
```

## Licence

Emblem's own code is proprietary (`LicenseRef-Proprietary`). `THIRD_PARTY_NOTICES.md` carries the notices of the code it studies and depends on.
