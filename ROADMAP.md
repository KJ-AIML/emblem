# Roadmap

The live state is the pinned issue [#1 "Where we are: phase status"](https://github.com/KJ-AIML/emblem/issues/1). Plans are in `docs/plans/`, close-outs (what landed, numbers, what is still open) in `log/devlog/`. Owner priorities (2026-11-23): ship 0.1.0 on macOS; then Windows and Linux; split view, several windows and extensions wait for later versions.

## Done (macOS)

| Phase | What | Plan | Close-out |
|---|---|---|---|
| P0-P2 | Spike (GPUI hosts WKWebView), foundation crates, engine, store, the memory demo and bench | `docs/plans/2026-11-06-emblem-p0-p2-plan.md` | `log/devlog/2026-11-07-p2-demo.md` |
| P3 | The daily browser: field, Shield, popups, dialogs, downloads, find, reader, PiP, bookmarks, history, settings, icons, script socket and MCP, updater core, bundle | `docs/plans/2026-11-08-emblem-p3-plan.md` | `log/devlog/2026-11-11-p3.md` |
| P3c | Sidebar window (tabs down the left) | `docs/plans/2026-11-15-emblem-p3c-sidebar-plan.md` | `log/devlog/2026-11-16-p3c-close-out.md` |
| P3d | Menu bar parity, first rounds | `docs/emblem/search-menu-parity.md` | `log/devlog/2026-11-16-p3d-menus.md` |
| P5a | Spaces and profiles (flag `spaces`, off) | `docs/plans/2026-11-17-emblem-p5-spaces-profiles-plan.md` | `log/devlog/2026-11-17-p5a-close-out.md` |
| P6 chrome | Dia-style chrome: toolbar in the card, pill tabs, colour per space, new-tab page | `docs/plans/2026-11-20-emblem-p6-chrome-plan.md` | `log/devlog/2026-11-21-p6-close-out.md` |
| P3e | Page tools and menu parity: print, PDF, save page, share, web inspector (flag), rename tab, `⌘K`, recent-tab switcher (flag) | `docs/plans/2026-11-23-emblem-p3e-page-tools-plan.md` | `log/devlog/2026-11-23-p3e-close-out.md` |
| P4 | Passwords (flag `passwords`, **off by default**): save prompt, offers, Passwords page, import | `docs/plans/2026-11-23-emblem-p4-passwords-plan.md`, ADR-005 (Proposed) | `log/devlog/2026-11-23-p4-close-out.md` |

## 0.1.0: the Mac browser (milestone `v0.1.0`)

Scope: everything above, with the `passwords` flag off by default, plus the automatic updater tracking this repo's GitHub Releases. Checklist: [#18](https://github.com/KJ-AIML/emblem/issues/18).

- [x] P0-P4, P3e, P5a, P6 chrome merged on the release line
- [x] Updater pointed at GitHub Releases
- [x] MIT licence, README, CONTRIBUTING, CODEMAP, SECURITY, this roadmap
- [x] Update key generated, constants filled, bundle, zip, appcast, signatures
- [x] `gh release create v0.1.0` (published 2026-11-29); Emblem can be the default web browser
- [ ] Real signing identity and the "no keychain prompt after a rebuild" check with the passwords flag on (owner; the identity "Emblem Local Signing" signed 0.1.0)
- [ ] `cargo xtask bench daily` on a quiet machine, and the comparison with other browsers: [#47](https://github.com/KJ-AIML/emblem/issues/47)
- [ ] Licence holder line confirmed (owner)
- [ ] The repository made public, then the updater's first-release check (owner)

What is left after the release, and where findings of real use go: [#46](https://github.com/KJ-AIML/emblem/issues/46) (0.1.1) and `docs/emblem/known-issues-0.1.0.md`.

Owner decisions and checks: [#16](https://github.com/KJ-AIML/emblem/issues/16).

## 0.2: split view and several windows (milestone `v0.2.0`, paused until after 0.1.0)

- Updater polish (menu states, release notes in Settings).
- P5b split view: [#28](https://github.com/KJ-AIML/emblem/issues/28).
- P5b several windows (`⌘N`): [#29](https://github.com/KJ-AIML/emblem/issues/29).
- Plan: `docs/plans/2026-11-24-emblem-p5b-split-windows-plan.md`.

## 0.3: extensions (milestone `v0.3.0`, paused)

- P6x E1, from a file or folder: [#30](https://github.com/KJ-AIML/emblem/issues/30).
- P6x E2, from the Chrome Web Store: [#31](https://github.com/KJ-AIML/emblem/issues/31).
- Plan: `docs/plans/2026-11-24-emblem-p6x-extensions-plan.md` (macOS 15.4+, WebKit's extension engine).

## Windows: P7 (milestone `windows`, next, built on the owner's Windows PC)

Read first: `CONTRIBUTING-WINDOWS.md`, then `docs/emblem/windows-handoff.md`, then `docs/plans/2026-11-24-emblem-p7-windows-plan.md`.

| Step | Issue |
|---|---|
| W0-S cfg-gate the shared code | [#19](https://github.com/KJ-AIML/emblem/issues/19) |
| W0-G gate patch so `cargo xtask verify` runs on Windows (owner-approved 2026-11-27; written on the Mac, to be run on Windows) | [#20](https://github.com/KJ-AIML/emblem/issues/20) |
| W1 window and one WebView2 page | [#21](https://github.com/KJ-AIML/emblem/issues/21) |
| W1b script pipe | [#17](https://github.com/KJ-AIML/emblem/issues/17) |
| W2 tabs, sleep, session, crashes, profiles, private; first numbers | [#22](https://github.com/KJ-AIML/emblem/issues/22) |
| W3 Shield and user scripts | [#23](https://github.com/KJ-AIML/emblem/issues/23) |
| W4 page tools | [#24](https://github.com/KJ-AIML/emblem/issues/24) |
| W5 passwords (Credential Manager, Windows Hello) | [#25](https://github.com/KJ-AIML/emblem/issues/25) |
| W6 packaging and updater | [#26](https://github.com/KJ-AIML/emblem/issues/26) |

## Linux: P8 (milestone `linux`)

WPE WebKit drawn by GPUI as a texture; the first risk is a GPUI external-texture hook. Epic: [#27](https://github.com/KJ-AIML/emblem/issues/27). No plan file yet (ADR-001 roadmap row P8).

## Later

- **P4b passkeys and security keys**: needs Apple's restricted browser entitlement, so an Apple developer account. [#2](https://github.com/KJ-AIML/emblem/issues/2).
- **P9 lite tabs** (Blitz experiment, ADR-001 F16): [#3](https://github.com/KJ-AIML/emblem/issues/3).

## Parity gaps and passwords follow-ups

From `docs/emblem/search-menu-parity.md` and the P3e/P4 close-outs:

| Gap | Issue |
|---|---|
| Welcome page | [#4](https://github.com/KJ-AIML/emblem/issues/4) |
| Tab groups (owner decision first) | [#5](https://github.com/KJ-AIML/emblem/issues/5) |
| Mute Tab (real audio mute) | [#6](https://github.com/KJ-AIML/emblem/issues/6) |
| Edit Bookmark… | [#7](https://github.com/KJ-AIML/emblem/issues/7) |
| Clear Browsing Data (cookies, sign-ins, cache) | [#8](https://github.com/KJ-AIML/emblem/issues/8) |
| Page zoom per site on disk | [#9](https://github.com/KJ-AIML/emblem/issues/9) |
| Per-profile vault | [#10](https://github.com/KJ-AIML/emblem/issues/10) |
| Same-origin iframe sign-ins | [#11](https://github.com/KJ-AIML/emblem/issues/11) |
| Keyboard selection in the offer list | [#12](https://github.com/KJ-AIML/emblem/issues/12) |
| Vault notices must not reflow the page (V-M5 follow-up) | [#13](https://github.com/KJ-AIML/emblem/issues/13) |
| "Not now" on the save prompt never works (bug) | [#14](https://github.com/KJ-AIML/emblem/issues/14) |
| Wrong password later prompts "Update password?" (bug) | [#15](https://github.com/KJ-AIML/emblem/issues/15) |

Smaller items still open in the close-outs (greying Back/Forward/Reopen by state, favicons in the lazy menus, land-on-release for `⌘K`, a page's own `window.print()`, the confirm-quit setting) are listed in `docs/emblem/search-menu-parity.md` and `log/devlog/2026-11-23-p3e-close-out.md`.
