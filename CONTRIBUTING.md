# Contributing to Emblem

Thank you for helping. This file is the practical guide: set-up, the rules, and how work flows from an issue to `main`. [AGENTS.md](AGENTS.md) is the short rule book (written for AI agents, binding for people too); where it and an ADR in `docs/decisions/` disagree, the ADR wins. [docs/CODEMAP.md](docs/CODEMAP.md) says where code goes.

Start with the pinned issue "Where we are: phase status": it lists what is done, what is next, and which issues are open.

## 1. Set up on macOS

1. Xcode Command Line Tools: `xcode-select --install`. A release build of GPUI compiles its Metal shaders with the Metal Toolchain (`xcodebuild -downloadComponent MetalToolchain`); a debug build does not need it.
2. [rustup](https://rustup.rs). The toolchain is pinned in `rust-toolchain.toml` (Rust 1.99.0 with rustfmt and clippy); the first `cargo` call installs it.
3. `cargo install --locked cargo-deny` (the licence check and the notices check use it), and `jq` (the notices script).
4. Once per clone, turn on the pre-push hook, which runs the local CI:
   ```sh
   git config core.hooksPath scripts/git-hooks
   ```

Everyday commands:

```sh
cargo build --workspace
cargo test --workspace
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings
cargo xtask verify                 # the gates: layers, never-abort, parity, purity, unsafe, tests, commands-complete
cargo xtask verify --only layers   # one gate
scripts/ci-local.sh                # everything CI runs (fmt, clippy, verify, cargo deny, notices)
cargo xtask bundle [--smoke]       # release build to dist/Emblem.app, signed ad-hoc, 20 MB budget check
```

**Run a test world**, never your real profile (rule R9):

```sh
cargo run -p emblem -- --world t1          # its own profile folder, settings, WebKit data, file keychain
cargo run -p emblem-bench -- --world t1 probe  # drive it over the script socket (`--help` lists the verbs)
```

A world name is 1 to 32 characters of `a-z0-9-`. A debug build without `--world` is world `dev`.

**The bench** (needs an unlocked, drawn GUI session and a quiet machine):

```sh
cargo xtask bench daily        # nine end-to-end checks plus the memory/CPU demo against the budgets
cargo xtask bench demo-local   # the P2 memory demo on local fixtures
cargo xtask bench footprint --runs 10
```

The bench builds its own bundle (`target/bench/Emblem.app`, bundle id `app.emblem.Emblem.bench`), so it shares nothing with a real install. Timing tests and the bench fail on a loaded machine (load above 4): re-run them when it is quiet, and never weaken the test.

After a dependency change, run `scripts/notices.sh` and commit the updated `THIRD_PARTY_NOTICES.md`.

## 2. Set up on Windows

Emblem runs on Windows, early and with parts missing ([docs/emblem/parity-mac-windows.md](docs/emblem/parity-mac-windows.md)); the port (P7) goes on. **Read [CONTRIBUTING-WINDOWS.md](CONTRIBUTING-WINDOWS.md) first** (set-up, first task, branches, checks), then [docs/emblem/windows-handoff.md](docs/emblem/windows-handoff.md), the long version written for an AI agent. In short:

- Visual Studio 2022 Build Tools with the C++ toolchain and the Windows 11 SDK (GPUI's release build needs `fxc.exe`), Git, rustup (`x86_64-pc-windows-msvc`, or `aarch64` on ARM), `cargo-deny`.
- The WebView2 runtime (preinstalled on Windows 11; `winget install --id Microsoft.EdgeWebView2Runtime` otherwise).
- `git config --global core.autocrlf false` and long paths on; clone to a short path such as `C:\dev\emblem`.
- The plan is [docs/plans/2026-11-24-emblem-p7-windows-plan.md](docs/plans/2026-11-24-emblem-p7-windows-plan.md) (steps W0 to W6, one issue each, milestone `windows`).
- Work on `win/<step>` branches (`win/w0-cfg`, `win/w1-window`, ...) cut from `main`; merge `main` into them (never rebase a shared branch); keep `docs/emblem/windows-status.md` current.
- `cargo xtask verify` runs on Windows since the gate patch W0-G (it leaves the two macOS-only crates out of the test gate by itself; `bench`, `bundle`, `icon` and `sign-setup` are macOS-only for now). `scripts/ci-local.ps1` is the Windows twin of `scripts/ci-local.sh`. Clippy still needs `--exclude emblem-sys-mac --exclude emblem-web-wk`.
- `crates/emblem-sys-mac` and `crates/emblem-web-wk` are macOS-only: never build them on Windows.

## 3. The golden rules, in plain words

The full text is ADR-001 section 4 and [AGENTS.md](AGENTS.md).

- **R1 Memory has a budget.** Every tab is in exactly one memory state (Active, Background, Sleeping, Record). Only the engine creates web views, and only for Active or Background tabs.
- **R2 The network is an allow-list.** Only `emblem-net` opens a connection, and every request names a purpose with a fixed host rule. Tests use local fixtures, never the internet.
- **R3 Secrets stay with the person.** Password commands are for the UI only, never scripts. Showing or copying a password needs Touch ID (or the system's equivalent) or the account password.
- **R4 Private means nothing on disk.** A private tab's data can never reach the store: the store only takes `Persisted<T>`, which cannot be built from a private event.
- **R5 Never crash.** Every command runs under `catch_unwind`; every callback from the OS into Rust goes through the trampoline guard; a crashed page gets one automatic reload, never a loop.
- **R6 New things are off until turned on.** Every feature beyond the core has a flag that defaults to off, and a switch in Settings.
- **R7 Nothing fills itself.** The vault only offers; filling needs a user-gesture token that only the UI can make.
- **R8 Unsafe lives in one place per OS.** `unsafe` is forbidden everywhere except the platform crates (`emblem-sys-mac`, `emblem-web-wk`; on Windows `emblem-sys-win`, `emblem-web-wv2` after ADR-007), and every `unsafe` block has a `// SAFETY:` line right above it.
- **R9 A test run never touches a real profile.** Use `--world NAME`. Never open, copy or delete anyone's real browser data, keychain or profile.

Code rules: no `unwrap`, `expect`, `panic!`, `todo!`, `unimplemented!`, `unreachable!`, `dbg!` or `as` casts outside tests; never `panic = "abort"`; no new `#[allow(...)]`; commands do no I/O (they return events and effects); command ids are `<entity>.<verb>` with a camelCase verb.

## 4. Gate files: only the owner edits them

These files are the checks. Nobody but the owner changes them, and never to make your own change pass:

- `xtask/**`
- the lint tables in the root `Cargo.toml` (and their repeats in `crates/emblem-sys-mac/Cargo.toml` and `crates/emblem-web-wk/Cargo.toml`)
- `clippy.toml`, `deny.toml`, `rust-toolchain.toml`
- `.github/**`, `scripts/**`
- `docs/decisions/**` (existing ADRs)
- any new `#[allow(` (the `unsafe_code` allow in the platform crates is the one exception)

`CODEOWNERS` lists them. If a gate is wrong or blocks you, write the exact change you propose in the issue or PR description; the owner decides.

## 5. How we work

- **Tests first.** Write the failing test, then the code. The tree builds at every commit.
- **Mutation check.** For a fix or a new rule, break the code on purpose once (flip a condition, drop a call) and check that a test fails; then put it back. Say in the devlog which mutations you ran and that they were killed.
- **A devlog entry per task.** A new file `log/devlog/YYYY-MM-DD-<slug>.md`: what landed, numbers (tests, bench), `[decided-by-agent]` or `[decided]` calls with the reason, and "Still open". One file per entry; never rewrite another entry.
- **Commits.** Small, each building. Subject `type(scope): what changed`, with `type` one of `feat`, `fix`, `test`, `docs`, `chore`, `merge`, and the scope the phase or area (`P4`, `P7-W1`, `release`). AI-assisted commits end with a `Co-Authored-By:` trailer naming the model.
- **Branches and PRs.** One topic per branch and per PR, into `main`. Before you ask for review: `cargo fmt --all`, clippy with `-D warnings`, `cargo xtask verify` (or `scripts/ci-local.sh`), and the devlog entry. The owner merges.
- **Two platforms, one browser.** Every issue and PR says what the other platform does (the templates in `.github/` ask); a difference between the Mac and Windows is an entry in `docs/emblem/parity-mac-windows.md`, and a `cfg(windows)` / `cfg(unix)` / `cfg(target_os)` in shared code is a row in `docs/emblem/parity-sites.txt` (`cargo xtask verify` has a `parity` gate). The rules are in the first section of that file.
- **Decisions.** When you must choose and the plan does not say, choose, write it down as `[decided-by-agent]` (or your name) with the reason, and keep going. A design change gets a new ADR file in `docs/decisions/` with status **Proposed**; never edit an Accepted ADR. Things only the owner can do (accept an ADR, approve a gate change, add a dependency, sign a release) go in the issue as "Owner items".
- **Dependencies.** A new crate needs a reason in `Cargo.toml`, a licence that `deny.toml` allows, the right layer (see CODEMAP), and a regenerated `THIRD_PARTY_NOTICES.md`.

## 6. Lessons from the machine (read these)

- **Disk.** A `target/` folder is about 25 GB. Several worktrees each with their own `target/` filled the disk once: keep at most two or three, check `df -h` before heavy builds, and remove a worktree as soon as its branch is merged.
- **One GUI driver at a time.** The live window suites (`cargo test -p emblem-web-wk --test wk -- --ignored`, the sys-mac window suite) and the bench drive the WindowServer. Two at once collide. They also need an unlocked, drawn session; on a locked screen they fail or hang.
- **Never type text and then press Return through UI automation.** System Events `keystroke` types through the current keyboard input source; on a non-ASCII source (Thai, for example) `127.0.0.1:18941/` came out wrong and Return sent it as a web search. Submit addresses through the script socket (`field.submit`) and use key codes for keys. Before any synthetic key or click, check in the same call that Emblem is the frontmost app.
- **Never touch real keychains in tests.** A test world uses its own file keychain inside its world folder, quiet reads only. Check `security list-keychains -d user` before and after a live vault suite: it must be unchanged. Never read, write or delete items of the login keychain or of another app.
- **Clean up test worlds** you create: `~/Library/Application Support/Emblem (<world>)` and the world's WebKit store under `~/Library/WebKit/`. Remove only what you created, by exact path.
- **Timing tests** (`rank_perf`, the 30k-history load) and the bench's cold start fail on a busy machine. Run them alone on a quiet machine before you call them failed.

## 7. Reporting bugs and security issues

Bugs: open an issue with the steps, what you expected, what happened, the macOS version and the Emblem version (Emblem > About Emblem). Never paste passwords, cookies or real profile data.

Security vulnerabilities: do **not** open a public issue. See [SECURITY.md](SECURITY.md).

By contributing you agree that your contribution is released under the MIT licence of this repository ([LICENSE](LICENSE)).
