# Emblem

A light, fast desktop web browser written in Rust. [GPUI](https://github.com/zed-industries/zed) (the UI library of the Zed editor) draws the window, the sidebar and the address field; pages are shown by the system's own web engine (WKWebView on macOS), hosted as native child views. The aim is a browser that uses less CPU and memory than the ones in daily use: one field, tabs down the side, tabs that sleep, ads blocked before they load, and passwords kept in the system keychain.

macOS comes first. Windows (WebView2) and Linux (WPE WebKit) come next, behind the same `WebEngine` port. **Windows contributors: start at [CONTRIBUTING-WINDOWS.md](CONTRIBUTING-WINDOWS.md).**

## Status: 0.1.0 (macOS, release in preparation)

Release 0.1.0 is the Mac browser with everything up to and including the passwords phase (P4). The release itself (signed update feed, tag, public repo) is tracked in issue #18; until it is cut, build from source. See [ROADMAP.md](ROADMAP.md) and the pinned issue "Where we are: phase status" for the live state.

**What works**

- Sidebar window (tabs down the left, as in Arc, Zen or Dia) with a toolbar in the page card; tabs on top is a setting.
- One address field: addresses, searches, open tabs, history and bookmarks; `⌘K` searches open tabs.
- Tabs that sleep: only the front tab and recent background tabs hold a web view; 50 restored tabs load one page.
- Shield: ads and trackers blocked before load (WebKit content rules), and hide part of a page.
- Private tabs that write nothing to disk.
- Downloads, find, reading mode, picture in picture, print, export as PDF, save page, share, page zoom.
- Bookmarks (with HTML import), history (with clear by range), the new-tab page, settings.
- Spaces and profiles, colour per space (flag `spaces`, off by default).
- Passwords: save prompt, offers under the sign-in field, the Passwords page with Touch ID, import from CSV (flag `passwords`, **off by default**; known defects are listed in the issues).
- The automatic updater: checks this repo's GitHub Releases once a day, verifies a minisign signature, and swaps the new app in at the next launch, never mid-session.
- A script socket and an MCP server for driving **test worlds** only.

**What does not work yet**

- Several windows (`⌘N`) and split view: planned for 0.2 (P5b).
- Extensions: planned for 0.3 (P6x).
- Passkeys and security keys: hidden while Passwords is on (P4b; needs an Apple developer account).
- Windows and Linux: not built yet. Windows (P7) is next and open for contributors: [CONTRIBUTING-WINDOWS.md](CONTRIBUTING-WINDOWS.md), issues #19 to #26. Linux is P8 (#27).
- Some menu items Search has (Welcome, tab groups, Mute Tab, Edit Bookmark, Clear Browsing Data for cookies and cache): see [docs/emblem/search-menu-parity.md](docs/emblem/search-menu-parity.md).

## Performance

The owner's priorities are, in order: low memory, low CPU, then features. Idle CPU must be near zero (no polling timers). Measured with `cargo xtask bench daily` on an Apple Silicon Mac (release bundle, test world; numbers from `log/devlog/2026-11-23-p3e-close-out.md` and `log/devlog/2026-11-23-p4-close-out.md`):

| | measured | budget |
|---|---|---|
| cold start (median of 3) | ~354 ms (quiet machine) | within 5 % of the P2 baseline |
| idle CPU (median of 3) | ~0.05 to 0.07 % of one core | ≤ 0.5 % |
| own memory footprint | ~75 MB (low mode) to ~90 MB (high mode; one extra 15 MB GPU drawable in some launches) | P2 + 5 % |
| app bundle (`dist/Emblem.app`) | ~18 MB (17.9 MB at P4) | ≤ 20 MB |

Pages themselves run in WebKit's own processes; their memory is counted separately by the bench.

## Build from source (macOS)

You need macOS 14 or later (the bundle's minimum), the Xcode Command Line Tools (`xcode-select --install`) and [rustup](https://rustup.rs). The toolchain is pinned in `rust-toolchain.toml` (Rust 1.99.0, edition 2024); `rustup` installs it on the first `cargo` call.

```sh
cargo build --workspace
cargo test --workspace
cargo xtask verify        # the repo's gates: layers, never-abort, purity, unsafe, tests, commands-complete
cargo xtask bundle        # release build, writes dist/Emblem.app (signed ad-hoc), checks the 20 MB budget
```

[CONTRIBUTING.md](CONTRIBUTING.md) has the full set-up, the rules and the bench.

### Build from source (Windows)

Emblem **does not run on Windows yet**. The port (P7) is under way and the first step, making the shared code compile there, is open: issue [#19](https://github.com/KJ-AIML/emblem/issues/19). [CONTRIBUTING-WINDOWS.md](CONTRIBUTING-WINDOWS.md) has the tools to install (Git, Visual Studio 2022 Build Tools with the Windows 11 SDK, rustup, `cargo-deny`), how to clone, the branch and PR flow, and the checks to pass. The two macOS crates (`emblem-sys-mac`, `emblem-web-wk`) and `xtask` do not build on Windows yet; on Windows, `cargo test --workspace` needs `--exclude xtask --exclude emblem-sys-mac --exclude emblem-web-wk`.

### Test worlds: never your real profile

Every run from `target/`, and every run with `--world NAME`, uses a **test world**: its own profile folder, settings, WebKit data and (for passwords) its own file keychain. A debug build without `--world` is world `dev`.

```sh
cargo run -p emblem -- --world t1
dist/Emblem.app/Contents/MacOS/emblem --world t1     # try the bundle without touching your profile
```

Only an app started from `/Applications` (or `dist/Emblem.app` opened in place) uses your real profile.

### Install

Quit Emblem if it is running, move the old `/Applications/Emblem.app` to the Trash, then:

```sh
ditto dist/Emblem.app /Applications/Emblem.app
```

Emblem is not notarised. A copy you built yourself opens directly. A downloaded copy is blocked on its first launch: open System Settings > Privacy & Security, find the message about Emblem, click Open Anyway and confirm.

An ad-hoc signature changes with every build, so macOS asks again for keychain access after a rebuild. `cargo xtask sign-setup` prints the steps to make a local signing identity once; then `cargo xtask bundle --identity "Emblem Local Signing"`.

Updates: `docs/emblem/updates.md` is the release runbook (the key, the feed, signing, rolling back by hand).

## Layout

```text
crates/   emblem-primitives, -blueprint, -domain (pure) < -store < -engine < -sys-mac, -web-wk, -net;  emblem-testkit
apps/     emblem (the GPUI app), emblem-bench (script-socket CLI), emblem-mcp (MCP server, test worlds only)
xtask/    the gates, the bench, the app bundle
docs/     decisions/ (ADRs), plans/ (phase plans), emblem/ (handoffs, runbooks, parity)
log/devlog/  one file per piece of work, newest last
```

## Read next

- [CONTRIBUTING.md](CONTRIBUTING.md): set-up on macOS, the rules, the workflow.
- [CONTRIBUTING-WINDOWS.md](CONTRIBUTING-WINDOWS.md): set-up, first task, branches and checks for the Windows port.
- [docs/CODEMAP.md](docs/CODEMAP.md): where to put code, and the port seams for other platforms.
- [ROADMAP.md](ROADMAP.md): what is done, what is next.
- [SECURITY.md](SECURITY.md): how to report a vulnerability.
- [AGENTS.md](AGENTS.md): the short rule book (written for AI agents, binding for everyone).
- `docs/decisions/ADR-001-emblem-design.md`: the design.

## Licence

Emblem is released under the MIT licence: see [LICENSE](LICENSE). [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md) carries the notices of the code it studies and depends on. Emblem studies the behaviour of the Search browser (Office Commun, MIT) and ports ideas into Rust; the name "Search" and its icon are not used by Emblem.
