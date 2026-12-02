# Contributing on Windows

This page is for anyone (a person or an AI agent) who works on Emblem from a Windows PC. The Windows port is phase **P7**; it is tracked by the issues of the `windows` milestone. [CONTRIBUTING.md](CONTRIBUTING.md) is the general guide (rules, workflow, macOS set-up); this page is the Windows-only part. The long version, written for an AI agent that has never seen the project, is [docs/emblem/windows-handoff.md](docs/emblem/windows-handoff.md): when this page and the handoff differ, the plan wins, and the ADRs win over both.

## Where things stand

- Emblem **does not run on Windows yet.** Nobody has built the workspace on Windows with this toolchain; the first task (W0-S) is to make the shared code compile there.
- The pure crates (`emblem-primitives`, `-blueprint`, `-domain`) should build and pass their tests on Windows as they are (the audit found no OS calls in them; not yet confirmed on a real PC: if one fails, that is your first finding).
- `emblem-store`, `emblem-net`, `emblem-engine`, `emblem-testkit` and the three apps need small `cfg` changes first (W0-S).
- `crates/emblem-sys-mac` and `crates/emblem-web-wk` are macOS-only. **Never build them on Windows.**
- `cargo xtask verify` runs on Windows since the gate patch (#20, W0-G): it leaves the two Mac crates out of its test gate by itself. `bench`, `bundle`, `icon` and `sign-setup` are macOS-only for now. `scripts/ci-local.ps1` runs the whole Windows CI job locally. (Nobody had run `verify` on a real Windows PC when the patch was written: if a gate or an `xtask` test fails there, that is a finding for the status file.)
- Pages on Windows will be shown by **WebView2**, hosted as a child window inside the GPUI window, behind the same `WebEngine` port the Mac uses. The plan is [docs/plans/2026-11-24-emblem-p7-windows-plan.md](docs/plans/2026-11-24-emblem-p7-windows-plan.md): Part 1 is the audit (every Windows problem, with file and line), Part 2 the decisions and the steps.

## 1. Set up the PC (once)

PowerShell, normal user:

```powershell
winget install --id Git.Git -e --source winget
winget install --id Microsoft.VisualStudio.2022.BuildTools -e --source winget --override "--quiet --wait --norestart --add Microsoft.VisualStudio.Workload.VCTools --add Microsoft.VisualStudio.Component.Windows11SDK.22621 --includeRecommended"
winget install --id Rustlang.Rustup -e --source winget
```

Open a **new** PowerShell window (so `PATH` is fresh), then:

```powershell
git config --global core.autocrlf false
git config --global core.longpaths true
rustup set default-host x86_64-pc-windows-msvc
rustup toolchain install 1.99.0 --profile minimal --component rustfmt --component clippy
cargo install --locked cargo-deny@0.20.2
```

Once, as Administrator (Cargo's checkouts have deep paths):

```powershell
New-ItemProperty -Path HKLM:\SYSTEM\CurrentControlSet\Control\FileSystem -Name LongPathsEnabled -Value 1 -PropertyType DWORD -Force
```

- **ARM64 PC** (`$env:PROCESSOR_ARCHITECTURE` says `ARM64`): use `aarch64-pc-windows-msvc` in `rustup set default-host` and say so in the status file.
- **WebView2 runtime:** preinstalled on Windows 11. If `Get-ItemProperty 'HKLM:\SOFTWARE\WOW6432Node\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}' -Name pv` prints nothing, run `winget install --id Microsoft.EdgeWebView2Runtime -e`.
- The Windows SDK is needed for `fxc.exe`: GPUI's **release** build uses it (debug builds do not).

## 2. Get the code

```powershell
mkdir C:\dev -Force; cd C:\dev
git clone https://github.com/KJ-AIML/emblem.git emblem
cd emblem
```

Use a short path such as `C:\dev\emblem`: deep paths and Windows' 260-character limit do not mix. Until the 0.1.0 release the repo is private: sign in first (`gh auth login`, or a Git Credential Manager prompt on the first clone). If GitHub is not an option, the handoff (section 3.3) describes a `git bundle` file as the fallback.

Prove the toolchain:

```powershell
rustup show                       # 1.99.0 must be active (from rust-toolchain.toml)
cargo build -p emblem-primitives -p emblem-blueprint -p emblem-domain
cargo test  -p emblem-primitives -p emblem-blueprint -p emblem-domain --locked
```

## 3. Pick the work

Issues carry the labels `platform:windows` and `phase:p7`; the milestone is `windows`. Each step has its own issue with what to read and the acceptance checks.

| Step | Issue | What | State |
|---|---|---|---|
| W0-S | #19 | `cfg`-gate the shared code so it compiles on Windows; ADR-007 (Proposed); start the status file | **start here** (`good first issue`) |
| W0-G | #20 | the xtask/CI patch so `cargo xtask verify` runs on Windows | **done on the Mac side; run it on Windows and report** |
| W1 | #21 | Windows window and one WebView2 page | after W0-S |
| W1b | #17 | the script pipe (bench and MCP) | after W1 |
| W2 | #22 | tabs, sleep, session, crashes, profiles, private tabs | after W1 |
| W3 | #23 | Shield and user scripts | after W2 |
| W4 | #24 | page tools | after W2 |
| W5 | #25 | passwords (Credential Manager, Windows Hello) | after W2; ADR-005 is Proposed |
| W6 | #26 | packaging and the updater | after W2 |

Say in a comment on the issue that you are on it. The pinned issue #1 shows where the whole project is.

## 4. Branches and pull requests

- All work is on a `win/<step>` branch cut from the newest `main`: `win/w0-cfg`, `win/w1-window`, `win/w1b-pipe`, and so on. One branch per step.
- Push only `win/*` branches. Never push to `main`, never force-push a branch someone has fetched, never delete the Mac side's branches (`p4*`, `p5*`, `p6*`).
- Open a pull request into `main` when a step is done, or when you are blocked and want a look. The Mac side builds the branch on macOS (you cannot) and merges it; do not merge it yourself.
- Changes to shared code (anything outside the two Windows crates: L0 to L4, `apps/*`, a Mac crate's `Cargo.toml`) go in their own small commit at the start of the branch and are listed in the status file under "Needs Mac verify". Keep them minimal and mechanical: nothing may change on macOS. Every PR also says what the Mac does for the same thing, in the "Platforms" part of the PR template, and a `cfg(windows)` you add in shared code needs its row in `docs/emblem/parity-sites.txt` and its entry in `docs/emblem/parity-mac-windows.md` (`cargo xtask verify` fails without them; the rules are in the first section of that file).
- When `main` moves, **merge** it into your branch (`git fetch origin; git merge --no-ff origin/main`); do not rebase a branch you have already sent. A new `Effect` variant, a new `Capabilities` field or a new call the app makes on the platform crates will fail to compile on Windows until you answer it: that is on purpose.
- Commit subjects as in `git log`: `type(P7-W0): what changed`, with `type` one of `feat`, `fix`, `test`, `docs`, `chore`, `merge`. End each message with a `Co-Authored-By:` line naming the model or person who wrote it.

## 5. Before you open a PR

All of these must pass on Windows (clippy and tests always leave out the two Mac crates):

```powershell
cargo fmt --all --check
cargo clippy --workspace --exclude xtask --exclude emblem-sys-mac --exclude emblem-web-wk --all-targets --locked -- -D warnings
cargo test   --workspace --exclude xtask --exclude emblem-sys-mac --exclude emblem-web-wk --locked
cargo deny check licenses bans
```

`cargo xtask verify` (or `pwsh scripts/ci-local.ps1`, which runs all four) replaces the test line. Then write the devlog entry and update the status file (section 7).

## 6. The rules, short

The full text is [AGENTS.md](AGENTS.md) and ADR-001 section 4.

- **Layers.** A crate may use only the crates above it; the platform crates never depend on each other. `windows*` and `webview2-com*` live only in the Windows platform crates (`emblem-sys-win`, `emblem-web-wv2`, added in P7; ADR-007 proposes them). Where the code goes: [docs/CODEMAP.md](docs/CODEMAP.md).
- **Tests first.** A failing test, then the code; the tree builds at every commit. Never weaken, delete or `#[ignore]` a test. A test that is Unix-only by nature (a symlink, a file mode, a Unix socket) gets `#[cfg(unix)]` and a line in the devlog.
- **No `unwrap`, `expect`, `panic!`, `todo!`, `unreachable!`, `dbg!` or `as` casts** in non-test code, and never `panic = "abort"`. No new `#[allow(...)]`: fix the warning, usually with a `#[cfg(...)]` on the item that is unused on Windows.
- **Test modules: never `#[cfg(all(test, unix))]`.** Clippy lets tests use `unwrap` only in a module whose attribute is exactly `#[cfg(test)]`; write `#[cfg(test)]` and `#[cfg(unix)]` as two attributes. (A `cfg(all(test, ...))` module passes on Windows, where it is not compiled, and fails clippy on macOS.)
- **Every callback from the OS or WebView2 into Rust goes through the crate's `trampoline::guard`** (R5: a panic must never cross the FFI line). Every `unsafe` block has a `// SAFETY:` line right above it.
- **An `Effect` match in the Windows engine has no `_ =>` arm.** An effect Windows cannot do returns `Err(WebError::new("unsupported on Windows: <Variant>"))`, never a panic.
- **R9: always run Emblem with `--world NAME`.** A test world has its own profile folder, settings and WebView2 data. Never point a run at your real profile, at Edge or Chrome data, or at a real account; never use real credentials in a test.
- **R2: no network in tests.** Use local files or a `127.0.0.1` server started by the test.
- **Gate files are the owner's:** `xtask/**`, the lint tables in `Cargo.toml`, `clippy.toml`, `deny.toml`, `.github/**`, `scripts/**`, existing files in `docs/decisions/**`. Propose a change in the status file or the issue; never edit a gate to make yourself pass. You may add a **new** ADR with status Proposed.
- **A new dependency** is an owner decision (licences and sources are checked by `deny.toml`): write it down as an owner item first. Use the `windows` crate version GPUI uses (check with `cargo tree -d`: one copy only).
- Do not ship an installer, sign anything or publish an update feed. Those are the owner's.

## 7. Reporting back

- **A devlog entry per task:** a new file `log/devlog/YYYY-MM-DD-p7-<step>-<slug>.md` with what landed, numbers (tests passed and failed per crate), `[decided-by-agent]` choices with the reason, what needs a Mac check, and what is still open. Never edit an old entry. The template is in the handoff, section 8.1.
- **The status file** `docs/emblem/windows-status.md` (it exists: fill in your machine and step rows; template in the handoff, section 8.2): steps and their state, "Needs Mac verify", "Proposed gate changes", "Owner items", the API the app needs from the Windows crates. The Mac side reads it, and writes "Incoming changes" for you in the same file.
- **Decide, do not ask.** When you must choose, choose, record it as `[decided-by-agent]` with the reason and keep going. What only the owner can do goes under "Owner items".

## 8. If you are an AI agent: the first message

Open the folder `C:\dev\emblem` in your agent IDE and start with:

> You are continuing Emblem (a light, fast desktop browser in Rust) on Windows. Read `CONTRIBUTING-WINDOWS.md`, then `docs/emblem/windows-handoff.md` completely (rules in sections 2 and 9), then `docs/plans/2026-11-24-emblem-p7-windows-plan.md` Part 1 (the audit) and Part 2 (the plan). Your first task is **W0-S** (issue #19), exactly as written in section 6 of the handoff, on a branch `win/w0-cfg`. Do not edit gate files. Write a devlog entry per task and keep `docs/emblem/windows-status.md` up to date.

## 9. When something goes wrong

| Symptom | Likely cause and fix |
|---|---|
| `link.exe not found`, or `cl.exe` missing | The C++ workload is not installed: re-run the Build Tools command in section 1 and open a new terminal. |
| `fxc.exe not found` in a **release** build | The Windows 11 SDK component is missing (section 1), or set `GPUI_FXC_PATH`. Debug builds do not need it. |
| `path too long` or odd Git errors | Long paths are off: run the registry line as Administrator, check `git config core.longpaths`, and clone to `C:\dev\emblem`. |
| `error: could not compile xtask` | After W0-G this is a bug: record it in the status file with the error. |
| `emblem-sys-mac` or `emblem-web-wk` fails to build | Never build them on Windows: add `--exclude emblem-sys-mac --exclude emblem-web-wk`. |
| `--locked` fails: "the lock file needs to be updated" | A dependency changed. Outside the plan's named crates that is not expected in W0: find out why. After a merge of `main`, take `main`'s `Cargo.lock` and run `cargo update --workspace` (handoff section 7). |
| A pure-crate test fails on Windows | That is a finding. Record it in the devlog; do not edit the test to pass. |
| A Unix-only test fails (`PermissionsExt`, symlink, `/Users/me/...` paths) | Put `#[cfg(unix)]` on it and say so in the devlog (handoff section 6, step 1). |
