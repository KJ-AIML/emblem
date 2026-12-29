<div align="center">

<img src="docs/emblem/design/peel/icon.svg" width="112" height="112" alt="Emblem app icon: a cream sticker with one peeled corner on a cobalt tile">

# Emblem

**Browse light.**<br>
A web browser for the Mac with tabs down the side, one field for everything, and ads stopped before they load. An 18 MB app that opens in about 354 ms.

[![macOS 14+](https://img.shields.io/badge/macOS-14%2B-2647D8?style=flat-square&logo=apple&logoColor=white)](#install)
[![Windows: early](https://img.shields.io/badge/Windows-early-6B7280?style=flat-square&logo=windows11&logoColor=white)](#roadmap)
[![Rust 2024](https://img.shields.io/badge/Rust-2024-CE422B?style=flat-square&logo=rust&logoColor=white)](#build-from-source)
[![License: MIT](https://img.shields.io/badge/license-MIT-10B981?style=flat-square)](LICENSE)

**[Install](#install)** · [A quick tour](#a-quick-tour) · [Performance](#performance) · [Architecture](#architecture) · [Guarantees](#guarantees) · [Roadmap](#roadmap)

<br>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/media/hero-dark.png">
  <source media="(prefers-color-scheme: light)" srcset="docs/media/hero-light.png">
  <img src="docs/media/hero-dark.png" width="840" alt="Emblem with tabs down the left side and one address field above an article page">
</picture>

<sub>Tabs down the side, one field on top. The page shown is a sample page, not a real site.</sub>

</div>

## What is Emblem

**Emblem is a web browser for the Mac.** You use it like any browser: type a search or an address, open tabs, keep bookmarks, download files, print. What is different is how it looks and how light it is.

- **Tabs sit down the side**, and **one field** does addresses, searches, your open tabs, history and bookmarks.
- **Ads and trackers are stopped before a page loads**, and tabs you are not using go to sleep. It stays small: about 354 ms to open, under 0.1 % CPU when idle.
- **It is open source** (MIT) and written in Rust. Pages are shown by the web engine already on your Mac, so there is no second engine to download or keep running.

## Install

macOS 14 or later, Apple Silicon. [Download the latest `Emblem-….zip`](https://github.com/KJ-AIML/emblem/releases/latest), unzip it and move `Emblem.app` to `/Applications`.

Emblem is not notarised, so macOS blocks a downloaded copy the first time. Open System Settings > Privacy & Security, find the message about Emblem, click **Open Anyway** and confirm. After that it updates itself from this repository's Releases (a signed feed, applied at the next launch, never mid-session). 

**Windows** (x64) has an early version: `Emblem-0.1.5-win-x64.zip` in [release 0.1.5](https://github.com/KJ-AIML/emblem/releases/tag/v0.1.5). It has no ad and tracker blocking, no saved passwords and no automatic updates yet. Linux is not released.

To open the links you click in other apps in Emblem, make it your default browser: System Settings > Desktop & Dock > Default web browser. Links and local HTML files then open as a new tab.

## A quick tour

<table>
  <tr>
    <td align="center" width="50%">
      <picture><source media="(prefers-color-scheme: dark)" srcset="docs/media/welcome-dark.png"><img src="docs/media/welcome-light.png" width="400" alt="The Welcome screen: Hello. This is Emblem, with the cream Peel sticker on a cobalt background"></picture><br>
      <sub><b>First run</b>: a short welcome</sub>
    </td>
    <td align="center" width="50%">
      <picture><source media="(prefers-color-scheme: dark)" srcset="docs/media/welcome2-dark.png"><img src="docs/media/welcome2-light.png" width="400" alt="The Welcome screen Make it yours: tabs down the side or along the top, a Spaces switch and eight colours to pick from"></picture><br>
      <sub><b>Make it yours</b>: tabs down the side or along the top, and one of eight colours</sub>
    </td>
  </tr>
  <tr>
    <td align="center" width="50%">
      <picture><source media="(prefers-color-scheme: dark)" srcset="docs/media/field-typing-dark.gif"><img src="docs/media/field-typing-light.gif" width="400" alt="Typing dai in the address field: open tabs, a bookmark and a search appear and update"></picture><br>
      <sub><b>One field</b>: open tabs, bookmarks and history as you type (sample pages)</sub>
    </td>
    <td align="center" width="50%">
      <picture><source media="(prefers-color-scheme: dark)" srcset="docs/media/tabs-dark.png"><img src="docs/media/tabs-light.png" width="400" alt="The sidebar with the front tab bright and the background tabs drawn dimmer because they are asleep"></picture><br>
      <sub><b>Tabs that sleep</b>: with 15 tabs open, 14 are asleep and hold no web view</sub>
    </td>
  </tr>
  <tr>
    <td align="center" width="50%">
      <picture><source media="(prefers-color-scheme: dark)" srcset="docs/media/private-dark.png"><img src="docs/media/private-light.png" width="400" alt="A private tab marked Private in the sidebar"></picture><br>
      <sub><b>Private tabs</b> are marked, and write nothing to disk</sub>
    </td>
    <td align="center" width="50%">
      <picture><source media="(prefers-color-scheme: dark)" srcset="docs/media/reader-dark.png"><img src="docs/media/reader-light.png" width="400" alt="Reading mode showing an article in a plain serif layout"></picture><br>
      <sub><b>Reading mode</b> for long articles</sub>
    </td>
  </tr>
  <tr>
    <td align="center" colspan="2">
      <picture><source media="(prefers-color-scheme: dark)" srcset="docs/media/shield-dark.png"><img src="docs/media/shield-light.png" width="820" alt="The same news page twice: with Shield off a sample ad slot shows at the top, with Shield on the slot is gone"></picture><br>
      <sub><b>Shield</b>: ads and trackers are blocked before the page loads (left: off, right: on)</sub>
    </td>
  </tr>
</table>

Also in it: `⌘K` to search your open tabs; find, picture in picture, print, export as PDF, save page, share, zoom and downloads; bookmarks with HTML import; history with clear by range; spaces and profiles (a flag, off by default); two pages side by side (split view, a flag, off by default); passwords in the system keychain with Touch ID (a flag, off by default; known defects are listed in the issues).

## Performance

Measured just before 0.1.0, not again since, with `cargo xtask bench daily` on an Apple Silicon Mac (release bundle, a quiet machine); the P3e and P4 close-outs in [`log/devlog/`](log/devlog/) have the runs. Page memory lives in WebKit's own processes and is counted separately.

| | Measured | Budget |
| :--- | :--- | :--- |
| Cold start (median of 3) | about 354 ms | within 5 % of the P2 baseline |
| Idle CPU (median of 3) | about 0.05 to 0.07 % of one core | 0.5 % or less |
| Own memory | about 75 MB (low mode) to 90 MB | P2 + 5 % |
| App bundle | about 18 MB | 20 MB or less |

## Architecture

[GPUI](https://github.com/zed-industries/zed), the UI library of the Zed editor, draws the window, the sidebar and the address field. The system's own web engine (WKWebView on macOS) shows the pages.

```mermaid
flowchart LR
  UI["apps/emblem<br/>GPUI window, sidebar, field"] --> ENG["emblem-engine<br/>every action is Engine::execute"]
  ENG --> DOM["emblem-domain<br/>tabs, history, Shield (pure)"]
  ENG --> STO["emblem-store<br/>profile on disk (redb)"]
  ENG --> WEB["emblem-web-wk<br/>pages in WKWebView"]
  ENG --> NET["emblem-net<br/>the only code that opens a connection"]
  ENG --> SYS["emblem-sys-mac<br/>native views, keychain"]
```

Layers L0 to L2 (`emblem-primitives`, `emblem-blueprint`, `emblem-domain`) are pure: no files, network or threads. L3 is the only user of the database, L4 is the engine, and the L5 platform crates never depend on each other. The engine defines the ports (traits); the L5 crates fill them and `apps/emblem` wires everything together. A crate may depend only on lower layers, and `cargo xtask verify` checks that. Windows (`emblem-sys-win`, `emblem-web-wv2`) plugs into the same ports. The code map is in [`docs/CODEMAP.md`](docs/CODEMAP.md).

## Guarantees

Five of the rules in [ADR-001](docs/decisions/ADR-001-emblem-design.md) section 4 (the others cover crashes, fills, unsafe code and test worlds):

| Rule | What it means |
| :---: | :--- |
| **R1** | Memory has a budget. Every tab is in one lifecycle state, and only Active and Background tabs hold a web view. |
| **R2** | The network is an allow-list. Only `emblem-net` opens a connection, and every request names a purpose with a fixed host rule. |
| **R3** | Secrets stay with you. Revealing or copying a password needs Touch ID or your password. |
| **R4** | Private means nothing on disk. Private-tab events cannot be written to the store. |
| **R6** | New things are off until you turn them on. Every feature beyond the core is a flag, default off. |

## Build from source

<details>
<summary><strong>macOS</strong>: needs macOS 14+, the Xcode Command Line Tools and <a href="https://rustup.rs">rustup</a> (the toolchain is pinned to Rust 1.99.0)</summary>

```sh
cargo build --workspace
cargo test --workspace
cargo xtask verify        # the repo's gates: layers, never-abort, parity, purity, unsafe, tests, commands-complete
cargo xtask bundle        # release build, writes dist/Emblem.app (signed ad-hoc), checks the 20 MB budget
```

Every run from `target/`, and every run with `--world NAME`, uses a **test world** with its own profile, so it never touches yours. [CONTRIBUTING.md](CONTRIBUTING.md) has the full set-up.

</details>

<details>
<summary><strong>Windows</strong>: early, and open for contributors</summary>

[CONTRIBUTING-WINDOWS.md](CONTRIBUTING-WINDOWS.md) lists the tools, the branch flow and the checks. The two macOS crates do not build on Windows; there, `cargo test --workspace` needs `--exclude emblem-sys-mac --exclude emblem-web-wk`. `cargo xtask verify` leaves them out by itself.

</details>

## Roadmap

| Version or track | Scope | State |
| :--- | :--- | :--- |
| **0.1** | The Mac browser, with passwords, spaces and split view behind flags | Released; [the latest](https://github.com/KJ-AIML/emblem/releases/latest) |
| **0.2** | Several windows | On the Mac since 0.1.9, off by default; tabs can be dragged between them since 0.1.10; Windows planned |
| **0.3** | Extensions | Planned |
| **Windows** (WebView2) | The browser without ad blocking, saved passwords and automatic updates; [what is missing](docs/emblem/parity-mac-windows.md) | Early, last released with 0.1.5 |
| **Linux** (WPE WebKit) | Epic [#27](https://github.com/KJ-AIML/emblem/issues/27) | Planned |
| **Passkeys** | Needs an Apple developer account | Later |

Live state: [ROADMAP.md](ROADMAP.md) and the pinned issue "Where we are: phase status".

## Read next

[CONTRIBUTING.md](CONTRIBUTING.md) · [CONTRIBUTING-WINDOWS.md](CONTRIBUTING-WINDOWS.md) · [docs/CODEMAP.md](docs/CODEMAP.md) · [ROADMAP.md](ROADMAP.md) · [SECURITY.md](SECURITY.md) (how to report a vulnerability) · [AGENTS.md](AGENTS.md) (the short rule book, written for AI agents and binding for everyone) · [update runbook](docs/emblem/updates.md) · [known issues in 0.1.0](docs/emblem/known-issues-0.1.0.md)

## Licence

Emblem is released under the MIT licence: see [LICENSE](LICENSE). [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md) carries the notices of the code it studies and depends on. Emblem studies the behaviour of the Search browser (Office Commun, MIT) and ports ideas into Rust; the name "Search" and its icon are not used by Emblem.
