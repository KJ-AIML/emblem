# Emblem on Windows: handoff for the Windows agent

You are an AI coding agent on the owner's Windows PC. You have never seen this project. This file tells you what it is, the rules you must obey, how to set up the machine, what to do first, and how to report back. Read all of it before you run anything. Every command here is meant to be pasted as written (PowerShell unless it says otherwise).

Written 2026-11-24 by the P7 planner on the Mac. **Refreshed 2026-11-27** for `main` = `9d55f74` (P4 passwords is in `main`, the repo is on GitHub, issues exist): section 0 is the new state, sections 3.3, 6, 7, 8.2 and 9 were corrected. The short version of the set-up and the flow is `CONTRIBUTING-WINDOWS.md` at the repo root. The plan you execute is `docs/plans/2026-11-24-emblem-p7-windows-plan.md` (the Mac workspace keeps a twin of it outside the repo). This handoff summarises it; where they differ, the plan wins, and `docs/decisions/ADR-*.md` win over both.

---

## 0. State of `main` when you start (2026-11-27)

- **Where:** `https://github.com/KJ-AIML/emblem`, branch `main` = `9d55f74`. The repo is **private** until release 0.1.0 (the owner gives you access: sign in with `gh auth login`).
- **What is in `main`:** everything the Mac browser has up to and including **P4 passwords** (flag `passwords`, off by default), P3e page tools, P5a spaces, P6 chrome and the F15 updater core (its feed follows GitHub Releases, ADR-008 Proposed; updates are off until the owner makes a signing key). So the P7 plan's "P4 is in progress, 50 Effect variants on `main`" is out of date: **`main` has 64 `Effect` variants, 32 `WebEvent` variants, 128 commands, and the vault ports** (`VaultStore`, `Authenticator`, `SecretBoard` in `crates/emblem-engine/src/ports.rs`; `Capabilities` has `sign_in_forms` and `passkeys`). W5 (passwords) is no longer waiting for P4; it waits for W2.
- **What is not in `main`, and will not arrive soon:** extensions (P6x, about ten `Extension*` effects, `Capabilities::extensions`, ADR-006). They are paused, so you will not get surprise `Effect` variants for a while. (Split view and several windows are in `main`, each behind its setting; Windows still draws one window, `G-18`.) When they come, section 7 tells you what to do.
- **Release 0.1.0 is macOS only.** Windows is not part of it; your work lands in `main` step by step and ships in a later release.
- **Mac test numbers at this commit:** 2,956 passed, 0 failed, 148 ignored (live-window tests are ignored by default). Your Windows numbers will differ (the Mac crates and `xtask` are excluded, Unix-only tests are `cfg`-ed out): write the totals you see in the devlog.
- **Where the work is tracked:** GitHub issues, milestone `windows`, labels `platform:windows` and `phase:p7`. Pinned issue #1 is the phase status. The steps: #19 W0-S (**yours, first**), #20 W0-G (owner-only gate patch), #21 W1, #17 W1b, #22 W2, #23 W3, #24 W4, #25 W5, #26 W6. Say in a comment that you are on a step.
- **Docs for contributors:** `CONTRIBUTING-WINDOWS.md` (set-up, flow, checks, troubleshooting), `docs/CODEMAP.md` (where code goes, the port seams), `ROADMAP.md`.

---

## 1. What Emblem is, and what the owner wants

- **Emblem is a light, fast desktop web browser written in Rust.** GPUI (the UI library of the Zed editor) draws the window, the sidebar, the tab list and the address field. Web pages are shown by the system's web view, hosted as a native child view inside the GPUI window. Today it runs only on macOS (WKWebView). Your job is the Windows port: pages in **WebView2**, the same Rust code for everything else.
- It is a feature port of another browser called Search (Swift, macOS). You do not need Search; the Mac side uses it as a read-only spec.
- **The owner's priorities, in order: low memory, low CPU, then features.** Idle CPU must be zero (no polling timers). Every tab has a memory state (Active, Background, Sleeping, Record) and background tabs go to sleep.
- **The owner delegates decisions.** Do not ask the owner questions. When you must choose, choose, write the choice down as `[decided-by-agent]` with the reason (in your devlog entry, and in the status file if the Mac side needs to know), and keep going. Things only the owner can do (accept an ADR, approve a gate change, add a dependency, buy a certificate) go in the status file under "Owner items"; work around them meanwhile.
- The owner prefers the sidebar-tabs look (tabs down the left, like Arc, Zen or Dia), not tabs across the top. Keep it on Windows.

## 2. The rules you must obey

These come from `AGENTS.md` at the repo root (read it: it is 44 lines). If `AGENTS.md` and an ADR disagree, the ADR wins.

### 2.1 Layers (ADR-001 "Crate tree")

```text
crates/
  L0 emblem-primitives  typed ids, SiteUrl, ErrorCode, Clock                       (pure)
  L1 emblem-blueprint   settings schema + defaults, flags, keymap, budgets          (pure)
  L2 emblem-domain      tabs, session, address, shield, history, bookmarks, ...    (pure)
  L3 emblem-store       the only redb user (the profile database)
  L4 emblem-engine      Command trait, Registry, Engine::execute, ports (traits only)
  L5 emblem-sys-mac     macOS system layer                      (unsafe allowed)  MACOS ONLY
  L5 emblem-web-wk      WebEngine for macOS: WKWebView           (unsafe allowed)  MACOS ONLY
  L5 emblem-net         the only crate that opens a network connection
  L5 emblem-sys-win     Windows system layer        (NEW in P7, unsafe allowed after ADR-007)
  L5 emblem-web-wv2     WebEngine for Windows: WebView2 (NEW in P7, unsafe allowed after ADR-007)
  T  emblem-testkit     fake engine, fake clock, fake vault (dev-dependency only)
apps/
  emblem                the GPUI app: views only; every action is Engine::execute
  emblem-bench          CLI that drives a running test world over the script socket/pipe
  emblem-mcp            MCP server (stdio) over the same socket/pipe
xtask/                  the gates: `cargo xtask verify`
```

- A crate may use only crates above it in this list. **L5 crates never depend on each other.**
- L0-L2 are pure: no `std::fs`, `std::net`, `std::process`, `std::thread`, `SystemTime`/`Instant`, no `tokio`, `redb`, `gpui`, `objc2`, `windows`. The `purity` gate checks it.
- `gpui` only in `apps/emblem` and the `emblem-sys-*` crates. `redb` only in `emblem-store`. HTTP clients and TLS only in `emblem-net`.
- Commands do no I/O: they return events and effects; the engine applies effects through ports (`crates/emblem-engine/src/ports.rs`: `WebEngine`, `Capabilities`, `WebEvent`; `crates/emblem-engine/src/effects.rs`: `Effect`).

### 2.2 Golden rules R1-R9 (ADR-001 section 4)

- **R1 Memory has a budget:** every tab is in exactly one lifecycle state; only `emblem-engine` creates web views, and only for Active/Background tabs.
- **R2 The network is an allow-list:** only `emblem-net` opens a connection, and every request names a purpose with a fixed host rule. Your tests use local fixtures, never the internet.
- **R3 Secrets stay with the person:** vault commands are UI-only; revealing or copying a password needs Windows Hello or the account password.
- **R4 Private means nothing on disk:** private tabs leave no trace in the profile folder (on Windows: including the WebView2 user-data folder).
- **R5 Never crash:** `Engine::execute` runs each command under `catch_unwind`; **every callback from the OS or WebView2 into Rust goes through the crate's `trampoline::guard`** (a panic must never unwind across FFI); a crashed page gets one automatic reload, never a loop.
- **R6 New things are off until turned on:** every feature beyond the core has a blueprint flag, default `false`.
- **R7 Nothing fills itself:** the vault only offers; filling needs a user gesture.
- **R8 Unsafe lives in one place per OS:** `unsafe_code = "forbid"` everywhere except the platform crates (`deny`, each `unsafe` with a `// SAFETY:` comment directly above it).
- **R9 A test run never touches a real profile:** always run Emblem with `--world NAME` (a test world: its own folder, settings and WebView2 data). A debug build without `--world` is world `dev`. **Never run against the owner's real profile, never open or copy the owner's Edge/Chrome data.**

### 2.3 Code rules

- **Never `unwrap`, `expect`, `panic!`, `todo!`, `unimplemented!`, `unreachable!`, `dbg!`, or `as` conversions** in non-test code (denied by lints; tests may unwrap). Never `panic = "abort"`.
- **Never add `#[allow(...)]`** (the only exception is `#![allow(unsafe_code)]` at the top of a module in a platform crate). Fix the warning instead; on Windows that usually means a `#[cfg(...)]` on the item that is unused there.
- Edition 2024, toolchain `1.99.0` (pinned in `rust-toolchain.toml`), no `tokio` in L0-L3, env vars prefixed `EMBLEM_`.
- **Tests first:** write the failing test, then the code. The tree must build at every commit.
- **Test modules: never `#[cfg(all(test, unix))]`.** Clippy's allow-unwrap-in-tests only sees a module whose attribute is exactly `#[cfg(test)]`. Write `#[cfg(test)]` and `#[cfg(unix)]` (or `#[cfg(target_os = "macos")]`) as two attributes: otherwise it passes on Windows (the module is not compiled there) and fails clippy on the Mac.
- **An `Effect` match in the Windows engine has no `_ =>` arm.** Every variant gets its own arm, so a new variant added on the Mac line fails to compile on Windows and forces a decision. An effect Windows cannot do returns `Err(WebError::new("unsupported on Windows: <Variant>"))`, never a panic.
- `Capabilities` on Windows is built as a full struct literal (no `..Default::default()`), for the same reason.

### 2.4 Gate files: never edit them

`xtask/**`, the lint tables in the root `Cargo.toml` (`[workspace.lints.*]`) and in `crates/emblem-sys-mac/Cargo.toml` and `crates/emblem-web-wk/Cargo.toml`, `clippy.toml`, `deny.toml`, `.github/**`, `scripts/**`, existing files in `docs/decisions/**`. You may **add a new** ADR file with status Proposed (`docs/decisions/ADR-007-windows-platform.md` is yours: ADR-006 is taken by the Mac line's extensions work). When a gate must change for Windows (it must, see W0-G), you write the exact change as a proposal in the status file and the Mac controller applies it after the owner says yes. Never edit a gate to make yourself pass.

### 2.5 What "done" means for every task

1. `cargo fmt --all`
2. `cargo clippy` with `-D warnings` (the exact form for your stage is in section 6)
3. `cargo xtask verify` (W0-G is in `main` after the Mac side merged it: merge `main` into your branch first)
4. the tests (`cargo test ... --locked`)
5. a devlog entry (section 8) and a commit.

### 2.6 Commits

- Small commits, each building. Subject style as in `git log`: `type(P7-W0): what changed` with `type` one of `feat`, `fix`, `test`, `docs`, `chore`, `merge`.
- End every commit message with a co-author trailer naming **your** model, in the same form the repo uses (see `git log -3 --format=%B main`), for example:
  `Co-Authored-By: <your model name> <noreply@<your vendor domain>>`
- Never commit secrets, never commit `target/`, never commit anything from a real profile.

## 3. Set up the Windows PC

Run PowerShell as your normal user unless a step says "admin".

### 3.1 Tools

```powershell
# Git
winget install --id Git.Git -e --source winget
# Visual Studio 2022 Build Tools with the C++ toolchain and the Windows 11 SDK (fxc.exe, needed by GPUI release builds)
winget install --id Microsoft.VisualStudio.2022.BuildTools -e --source winget --override "--quiet --wait --norestart --add Microsoft.VisualStudio.Workload.VCTools --add Microsoft.VisualStudio.Component.Windows11SDK.22621 --includeRecommended"
# rustup (it reads rust-toolchain.toml in the repo and installs 1.99.0 by itself)
winget install --id Rustlang.Rustup -e --source winget
```

Open a new PowerShell window afterwards (so `PATH` is fresh), then:

```powershell
git config --global core.autocrlf false
git config --global core.longpaths true
rustup set default-host x86_64-pc-windows-msvc
rustup toolchain install 1.99.0 --profile minimal --component rustfmt --component clippy
cargo install --locked cargo-deny@0.20.2
```

Admin, once (long paths; Cargo's git checkouts are deep):

```powershell
New-ItemProperty -Path HKLM:\SYSTEM\CurrentControlSet\Control\FileSystem -Name LongPathsEnabled -Value 1 -PropertyType DWORD -Force
```

If the PC is ARM64 (check with `$env:PROCESSOR_ARCHITECTURE`: `ARM64`), use `aarch64-pc-windows-msvc` instead of `x86_64-pc-windows-msvc` above and write it in the status file.

### 3.2 The WebView2 runtime

It is preinstalled on Windows 11. Check:

```powershell
Get-ItemProperty 'HKLM:\SOFTWARE\WOW6432Node\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}' -Name pv -ErrorAction SilentlyContinue
```

A version number (`pv`) means it is there. If not: `winget install --id Microsoft.EdgeWebView2Runtime -e`.

### 3.3 Get the repo

The repo is on GitHub: `https://github.com/KJ-AIML/emblem` (private until the 0.1.0 release; the owner gives you access). Sign in first (`gh auth login`, or the Git Credential Manager prompt on the first clone), then use way **B**. Way A (a bundle file) is only a fallback if GitHub is not available: the bundle the Mac side made earlier (`emblem-main.bundle`) is **older than `main`** (before P4), so refresh it before you rely on it.

**B. The GitHub remote (default).**

```powershell
mkdir C:\dev -Force; cd C:\dev
git clone https://github.com/KJ-AIML/emblem.git emblem
cd C:\dev\emblem
git log --oneline -3          # the newest commit must be 9d55f74 or later
# your work:
git checkout -b win/w0-cfg
git push -u origin win/w0-cfg
```

Push only `win/*` branches. Never push `main` (the repo's pre-push hook also refuses a push to an existing `main`), never force-push a branch the Mac side has fetched. Open a pull request into `main` when a step is done; the Mac side builds it on macOS and merges it. **Do not turn on the repo's pre-push hook** (`git config core.hooksPath scripts/git-hooks`): it runs `scripts/ci-local.sh`, a bash script that builds the Mac crates, which cannot work on Windows until W0-G adds the PowerShell twin. A fresh clone does not have the hook on.

Use a short path like `C:\dev\emblem`: deep paths and Windows' 260-character limit do not mix.

**A. A git bundle file (fallback only).** On the Mac, the controller runs (Mac shell, for reference):

```sh
git -C <the Mac checkout of emblem> bundle create ~/emblem-main.bundle main
git bundle verify ~/emblem-main.bundle
```

and the owner copies `emblem-main.bundle` to the PC, say to `C:\Users\<you>\Downloads\`. On the PC:

```powershell
mkdir C:\dev -Force; cd C:\dev
git clone -b main C:\Users\$env:USERNAME\Downloads\emblem-main.bundle emblem
cd C:\dev\emblem
git remote rename origin mac-bundle
git log --oneline -3
```

Later bundles from the Mac (a new `main`): copy the new file over the old one (same path), then `git fetch mac-bundle main:refs/remotes/mac-bundle/main` and merge it (section 7).

Sending your work back: one bundle per branch, holding only what `main` does not have:

```powershell
cd C:\dev\emblem
git bundle create C:\dev\win-w0-cfg.bundle main..win/w0-cfg
git bundle verify C:\dev\win-w0-cfg.bundle
```

The owner copies it to the Mac, where the controller runs `git fetch ~/win-w0-cfg.bundle win/w0-cfg:win/w0-cfg`.

### 3.4 First build (proves the toolchain)

```powershell
cd C:\dev\emblem
rustup show            # must say 1.99.0 is active (from rust-toolchain.toml)
cargo metadata --format-version 1 --no-deps > $null; echo $LASTEXITCODE   # 0
cargo build -p emblem-primitives -p emblem-blueprint -p emblem-domain
cargo test  -p emblem-primitives -p emblem-blueprint -p emblem-domain --locked
```

These pure crates (L0-L2) should compile and pass on Windows unchanged: the audit found no OS calls in them. If one fails, that failure is your first finding: record it, do not "fix" the test.

`emblem-store` and `emblem-net` do **not** compile on Windows yet (`socket.rs:17` and `fetch.rs:120` use `std::os::unix`), and `emblem-engine` and `emblem-testkit` depend on `emblem-store`, so they fail too. That is expected; W0 steps 1 and 2 fix it.

## 4. Read these, in this order

1. `AGENTS.md` (repo root).
2. `log/devlog/`: the newest file's "Still open" section (files sort by date in the name).
3. `docs/plans/2026-11-24-emblem-p7-windows-plan.md`: **Part 1, the audit** (every Windows problem with file and line) and **Part 2, the plan** (decisions, the Effect → WebView2 table, capabilities, budgets, the steps W0-W6).
4. `docs/decisions/ADR-001-emblem-design.md`: the "Engines" table, "Our scripts run where pages can't see them", "Pages inside a GPUI window", "Private tabs and sleep", F4, F10, F13, R1-R9, "Crate tree", §6.
5. `docs/decisions/ADR-002-unsafe-crates.md` (how an unsafe crate is allowed and checked).
6. `crates/emblem-engine/src/ports.rs` and `effects.rs` (what your engine implements), `crates/emblem-web-wk/src/lib.rs` around `impl WebEngine for WkEngine` (how the Mac engine does it), `crates/emblem-sys-mac/src/lib.rs` (the list of what the system layer offers the app).

The other plans in `docs/plans/` are the Mac line's. P4 passwords is already in `main` (its plan tells you what the vault ports mean for W5); P5b split view and windows and P6x extensions are paused. Skim them only to know what will arrive later in `main`.

## 5. What is macOS-only today

- `crates/emblem-sys-mac`, `crates/emblem-web-wk`: macOS only. **On Windows, never build them**: every command you run excludes them (`--exclude emblem-sys-mac --exclude emblem-web-wk`). Do not edit them except when the plan says so (a rename for the app facade, b7).
- `apps/emblem`, `apps/emblem-bench`, `apps/emblem-mcp`: use the Mac crates and Unix sockets; W0 makes them compile on Windows as stubs, W1/W1b make them real.
- `xtask`: after the W0-G gate patch (written by the Mac controller, 2026-11-27, owner-approved) `cargo xtask verify` is meant to run on Windows; `bench`, `bundle`, `icon` and `sign-setup` stay macOS-only (`cfg(target_os = "macos")`) and print "macOS only for now" elsewhere. **Nobody has run it on a real Windows PC yet: you are the first.** Cross-checks done on the Mac: xtask compiles and passes clippy `-D warnings` for `x86_64-pc-windows-gnu`. If a gate or an `xtask` test fails on Windows (path separators in a test, a gate that reads paths with `/`), record it in the status file with the exact error; fixes to `xtask/**` come back to the Mac controller (gate files).
- `scripts/*.sh`: bash; run them from Git Bash if needed. `scripts/ci-local.ps1` is the PowerShell twin of `ci-local.sh` (fmt, clippy, `cargo xtask verify`, `cargo deny`), the same steps as the `check-windows` CI job.

## 6. Your first task: W0-S (cfg-gating), exactly

Branch:

```powershell
cd C:\dev\emblem
git checkout main
git checkout -b win/w0-cfg
```

Goal: everything except the two Mac crates and `xtask` compiles, passes clippy and passes its tests on Windows, **and nothing changes on macOS** (the Mac controller verifies that before merging).

Do these, each as its own commit, tests first where there is behaviour:

1. **`crates/emblem-store/src/socket.rs`**: line 17 `use std::os::unix::fs::MetadataExt as _;` and `check_socket_dir` (about lines 154-170) become `#[cfg(unix)]`. The pure `socket_dir_problem` stays. The test module's Unix tests (its `use std::os::unix::fs::{PermissionsExt as _, symlink}` is at line 175; the helpers `folder_with`, `our_uid` and the test `fallback_dir_must_be_ours_0700` use it) become `#[cfg(unix)]`. The tests of the `sun_path` and `$TMPDIR` rules (`the_temporary_folder_decision_table`, `the_place_follows_the_length_of_the_profile_path`, `a_client_looks_in_the_temporary_folder_only_when_it_must`, lines 332-400; they compare against paths like `/var/folders/ab/cd/T/` and `/Users/me/Library/Application Support/Emblem (t1)`) describe a Unix-only rule and will fail on Windows only because `Path::join` writes `\`: put `#[cfg(unix)]` on them and say so in the devlog. (Line numbers moved when P4 landed; find the items by name.) Callers of `check_socket_dir` in the apps are Unix-only anyway (step 5).

   **General rule for a test that fails on Windows:** first decide whether the rule it tests is Unix-only by nature (Unix sockets, file modes, symlinks, `/`-rooted macOS paths): then `#[cfg(unix)]` on that test and a line in the devlog. If the rule should hold on Windows too, the test stays and the code (or an expected value built with string literals where `Path::join` would be right) is fixed. Never delete a test, never `#[ignore]` it.
2. **`crates/emblem-net/src/fetch.rs`, `create_new_private` (about lines 119-129)**: `.mode(0o600)` and its `use std::os::unix::fs::OpenOptionsExt` only `#[cfg(unix)]`; on Windows the same `create_new(true)` without a mode (the folder's ACL is the user's). Update the doc comment to say so.
3. **Tests that use Unix links or modes** become `#[cfg(unix)]`, nothing else about them changes: in `crates/emblem-store/tests/profile_files.rs` the test `a_profile_folder_that_is_a_link_is_not_followed` (its `symlink` is at line 223); in `crates/emblem-net/tests/file.rs` the tests `the_body_lands_in_the_file_with_its_hash_and_a_private_mode` (uses `PermissionsExt`, line 250) and `a_link_at_the_destination_is_not_followed` (uses `symlink`, lines 447 and 458). That is two tests in `emblem-net`, not three: the line numbers in the first version of this file were from before P4.
4. **`crates/emblem-engine/src/cmds/page_tools.rs:117-138`** `check_save_path` (audit b4). Write tests first in `crates/emblem-engine/tests/page_tools.rs`: `C:\Users\me\a.pdf` and `\\server\share\a.pdf` and `\\?\C:\a.pdf` are accepted; `C:a.pdf`, `a.pdf`, `C:\` and `C:\x\.pdf` are refused with the same messages as today. Then accept a drive path (`[A-Za-z]:\`) or a UNC path (`\\`) as absolute, and take the file name after the last `/` or `\`. No `cfg`: the rule is the same on every OS. Every existing test must still pass unchanged.
5. **`apps/emblem-bench`, `apps/emblem-mcp`**: in each `Cargo.toml`, move `nix` to `[target.'cfg(unix)'.dependencies]`; in `apps/emblem-mcp/Cargo.toml` move the dev-dependency `emblem-web-wk` to `[target.'cfg(target_os = "macos")'.dev-dependencies]`. In each `src/main.rs`, put `#[cfg(unix)]` on every `mod` line and on the existing `main` and its helpers, and add:
   ```rust
   #[cfg(windows)]
   fn main() -> std::process::ExitCode {
       eprintln!("emblem-bench: the Windows script pipe comes with P7 W1b");
       std::process::ExitCode::from(2)
   }
   ```
   (`emblem-mcp` says `emblem-mcp`). Put `#![cfg(unix)]` at the top of the test files that use Unix sockets (`apps/emblem-mcp/tests/stdio.rs`, and `#![cfg(target_os = "macos")]` on `apps/emblem-mcp/tests/live.rs`). Check `cargo tree -p emblem-mcp --target x86_64-pc-windows-msvc -e normal,dev` shows no `emblem-web-wk` and no `nix`.
6. **`apps/emblem`**: in `Cargo.toml` move `emblem-sys-mac`, `emblem-web-wk` and `nix` to `[target.'cfg(target_os = "macos")'.dependencies]` (and `emblem-web-wk`'s uses in dev-dependencies, if any, likewise). In `src/main.rs` put `#[cfg(target_os = "macos")]` on every `mod` line, every `use` and the existing `main`, and add a `#[cfg(not(target_os = "macos"))] fn main() -> std::process::ExitCode` that prints `Emblem for Windows is not built yet (P7 W1)` and returns 2. `gpui` and `gpui_platform` stay normal dependencies: they must compile on Windows (this is the real test of the toolchain: `gpui_windows` builds here).
7. **ADR-007** (new file `docs/decisions/ADR-007-windows-platform.md`, status Proposed; copy the header format of ADR-005): the two Windows crates join the unsafe list (superseding ADR-002's two-crate list), `windows*`/`webview2-com*` are restricted to them, the script pipe's trust rule (plan audit b3), the data root `%LOCALAPPDATA%` (b1), one WebView2 user-data folder per world with WebView2 profiles per Emblem profile (plan decision 9).
8. **The gate patch proposal (W0-G)**: write it under "Proposed gate changes" in `docs/emblem/windows-status.md`, as the exact diff you want (plan audit a10 plus the W0-G row: layers table rows, restricted rows, purity rows, unsafe allow-list and guard rows, `test_args` excludes on Windows, a `windows-latest` CI job, `scripts/ci-local.ps1`). Do not apply it.
9. **`docs/emblem/windows-status.md`** (the Mac side created it with the "Incoming changes" section filled; fill in the machine line and your step rows, keep the section headings; section 8.2 has the template) and your devlog entry. Also comment on issue #19 when you start and when the branch is ready.

**"Green" for W0-S on Windows** (all must exit 0):

```powershell
cargo fmt --all --check
cargo clippy --workspace --exclude xtask --exclude emblem-sys-mac --exclude emblem-web-wk --all-targets --locked -- -D warnings
cargo test   --workspace --exclude xtask --exclude emblem-sys-mac --exclude emblem-web-wk --locked
cargo deny check licenses bans
```

Paste the last lines of each into the devlog ("test result: ok. N passed; 0 failed" per crate; note the total). If `--locked` fails because `Cargo.lock` would change, you added or moved a dependency in a way that changes resolution: that is expected only when the plan adds a dependency (not in W0); find out why.

With the W0-G gate patch in `main` (merge `main` into your branch), the full gate runs on Windows too (`pwsh scripts/ci-local.ps1` does all of it):

```powershell
cargo xtask verify
cargo clippy --workspace --exclude emblem-sys-mac --exclude emblem-web-wk --all-targets --locked -- -D warnings
```

On Windows, clippy and test commands **always** keep `--exclude emblem-sys-mac --exclude emblem-web-wk` (the two Mac crates are never built on Windows; the patched `verify[tests]` adds the same excludes by itself).

Then W1 (window and one page) and the rest follow the plan's step table. Before starting each step, re-read its row and the decisions it cites.

## 7. Keeping the Windows work separate from the Mac line

- **Branches:** all your work is on `win/<step>` branches (`win/w0-cfg`, `win/w1-window`, `win/w1b-pipe`, ...), each cut from the newest `main` you have. One branch per step (or per parallel stream within a step).
- **Never** commit to `main`, rebase `main`, rewrite history someone has fetched, or delete the Mac side's branches. The Mac controller merges your branch into `main` after running the Mac gates.
- **Shared code first.** A change outside the Windows crates (L0-L4, `apps/*`, a Mac crate's `Cargo.toml`) goes in its own small commit at the start of the branch and is listed in the status file under "Needs Mac verify". You cannot build macOS on Windows, so the Mac controller must build it. Keep those changes minimal and mechanical.
- **Pulling Mac changes:** when a new `main` arrives (a new bundle or `git fetch`), merge it into your active branch (do not rebase a branch you already sent):
  ```powershell
  git fetch mac-bundle main:refs/remotes/mac-bundle/main   # bundle route; or: git fetch origin
  git merge --no-ff mac-bundle/main                         # or: origin/main
  ```
  Do this whenever `main` moves (the Mac side writes what changed under "Incoming changes" in the status file; P4 passwords is already in; P5b windows and P6x extensions are paused and, when they land, add `Effect` variants, `Capabilities` fields and `WebEvent`s) and before you hand a branch back.
- **After a merge**, the Windows build will fail where the Mac line added things: a new `Effect` variant (add its arm), a new `Capabilities` field (decide it), a new function the app calls on the platform crates (add the Windows twin in `emblem-sys-win`/`emblem-web-wv2`). That failure is intended.
- **`Cargo.lock` conflicts:** take `main`'s file, then re-resolve only the workspace:
  ```powershell
  git checkout --theirs Cargo.lock   # during a merge of main into your branch, "theirs" is main
  cargo update --workspace
  cargo test --workspace --exclude xtask --exclude emblem-sys-mac --exclude emblem-web-wk --locked
  ```

## 8. How to report back

### 8.1 A devlog entry per task

A new file per task: `log/devlog/YYYY-MM-DD-p7-<step>-<slug>.md` (for example `log/devlog/2026-11-25-p7-w0-cfg.md`). Never edit an old entry. Sections, as the existing entries do:

```markdown
# YYYY-MM-DD: P7 W0, cfg-gating for Windows

Branch `win/w0-cfg` from `main` <commit>. Plan: `docs/plans/2026-11-24-emblem-p7-windows-plan.md` (audit a1-a9, b4; step W0-S).

## What landed
- file by file, what changed and why.

## Numbers
- tests passed/failed per crate on Windows; build times if notable; for W2 and later the bench numbers.

## [decided-by-agent]
- each choice you made, with the reason.

## Needs Mac verify
- the commits that touch shared code.

## Still open
- what is not done, what failed, what you could not verify.
```

### 8.2 The status file the Mac side reads

Keep `docs/emblem/windows-status.md` current on your active branch (update it in every commit that changes the picture). Template:

```markdown
# Emblem on Windows: status

Updated: YYYY-MM-DD by the Windows agent (<model>).
Machine: Windows 11 <build>, <x86_64|ARM64>, WebView2 runtime <version>, rustc 1.99.0.
Based on main: <commit> (last merged from the Mac: <date>).

## Steps
| Step | Branch | State | Last commit | Notes |
|---|---|---|---|---|
| W0-S | win/w0-cfg | done / in progress / blocked | abc1234 | ... |

## Needs Mac verify (shared code)
- <commit> <subject>: <files>

## Proposed gate changes (for the Mac controller, after the owner's OK)
- <file>: <exact diff or precise description>

## Owner items
- ...

## API the app now needs from emblem-sys-win / emblem-web-wv2   (the Mac controller adds rows when a Mac phase adds a call)
- ...

## Incoming changes   (the Mac controller writes here)
- ...
```

Send the branch back (push `win/<step>` and open a pull request; the bundle route in section 3.3 is the fallback) when a step is done or when you are blocked on an owner item. Say so in a comment on the step's issue (#19 to #26, #17).

## 9. Do not

- Do not rewrite or "clean up" the pure layers (L0-L4) or the Mac crates. Change shared code only where the plan's audit says (class (b)) and keep each change small, tested and mechanical.
- Do not add a crate (a dependency or a workspace member) without writing an owner item for it first (licences and sources are checked by `deny.toml`, a gate file). The plan already names the ones P7 needs (`webview2-com`, direct `windows` use); still list them as owner items when you add them. The `windows` crate version must be the one GPUI uses (0.62): run `cargo tree -d` and avoid a second copy.
- Do not weaken, skip, ignore or delete a test, and do not mark tests `#[ignore]` to get green. A test that is Unix-only by nature (it makes a symlink or checks a file mode) gets `#[cfg(unix)]`, and you say so in the devlog.
- Do not edit a gate file (section 2.4) and do not add `#[allow(...)]`.
- Do not use `unwrap`/`expect`/`panic!` in non-test code, or `as` conversions.
- Do not run Emblem without `--world NAME`; do not point it at the owner's real profile, Edge profile or any real account; do not use real credentials in tests (R9).
- Do not open network connections in tests (R2): use the local fixtures the Mac tests use (`crates/emblem-web-wk/tests/` shows how; your live tests serve files from a local folder or a `127.0.0.1` server started by the test).
- Do not touch any branch that is not yours (yours are `win/*`; the Mac side's `p*` and `rel-*` branches are local to the Mac) and do not merge into `main`.
- Do not ship an installer, sign anything, or publish an update feed: those are the owner's.

## 10. Facts about the pinned GPUI you will need (checked on the Mac, 2026-11-24)

- GPUI is Zed's, pinned to rev `1478fb5e60f8b7852a2b0da32aa3da5cd9bb6954` (root `Cargo.toml`). It **has a Windows platform** (`crates/gpui_windows`: DirectX 11, DirectWrite, DirectComposition), chosen by `gpui_platform` on `cfg(target_os = "windows")`.
- It **does not host child windows for you.** You create the container `HWND`s (plan decisions 3-5). Get the GPUI window's `HWND` through `raw-window-handle` (`HasWindowHandle` gives `RawWindowHandle::Win32`).
- GPUI draws through DirectComposition with a non-topmost target (`directx_renderer.rs`: `CreateTargetForHwnd(hwnd, false)`), so **child HWNDs appear above GPUI's drawing**, like the Mac. Anything that must cover the page (address suggestions, menus) is a separate GPUI `WindowKind::PopUp` window (the "overlay"), owned by the main window.
- Custom caption buttons: tag GPUI elements with `.window_control_area(WindowControlArea::Close | Max | Min | Drag)`; GPUI answers `WM_NCHITTEST` with `HTCLOSE`/`HTMAXBUTTON`/`HTMINBUTTON`/`HTCAPTION` (Snap Layouts work on the Max button).
- GPUI keeps the app's `Menu` tree on Windows (`set_menus`/`get_menus`) but shows no menu bar: the app draws it (plan decision 7).
- Release builds of `gpui_windows` need `fxc.exe` (Windows SDK) or `GPUI_FXC_PATH`; debug builds do not.
- `GPUI_DISABLE_DIRECT_COMPOSITION=1` switches GPUI to a plain swap chain (debugging only).

## 11. What nobody has verified yet (you will be the first)

- That the workspace (with GPUI) builds with rustc 1.99.0 on MSVC.
- That a WebView2 child `HWND` really composes above GPUI's DirectComposition content without flicker, and how it behaves on a DPI change.
- Whether `SetWindowRgn` rounded corners on the page container look acceptable (plan decision 5).
- Whether the DevTools-protocol isolated world works for our scripts (plan decision 11; W3's first task).
- The cost of Shield's `WebResourceRequested` filters with the curated list (plan decision 12).
- Which `webview2-com` release is built on `windows` 0.62 (one `windows` crate in the graph).
- Every Windows memory number (plan "Budgets"); the first ones come from W2.

Record each finding in the devlog the day you learn it.
