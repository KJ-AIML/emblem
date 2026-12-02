# Mac and Windows: where the features are the same, and where they are not

Updated 2026-12-02 against `main` `1d92873` (Mac `v0.1.0`; Windows pre-release `v0.1.0-win-preview.4`) and the open PR #59. Keep it current: the Windows agent adds its pieces in its PRs, and the Mac side checks the table when it verifies a PR. A cell marked **?** has not been checked by anyone; it is not a claim.

**Legend:** ✅ done and driven at least once · 🟡 done in code, not driven with real input yet · ⬜ not there · **?** unknown.

## Shared by construction (one GPUI codebase: `apps/emblem`, the engine, the domain crates)
The window, the sidebar and tabs strip, the one address field and its suggestions, the Welcome page, the New Tab page, Bookmarks, History, Settings, Downloads, the Hidden page, the cards and banners, the notices (page failed to load, downloads, "Version X is ready"), the keyboard handling of Settings, the address rules (`emblem://` pages never go to a search), the session and the stores. What is shared is written once, but **what has been driven with real input is Mac only** (five passes on the Mac, none yet on Windows: issue #55).

## Per feature (each side has its own page engine: WKWebView on the Mac, WebView2 on Windows)
| Feature | Mac 0.1.0 | Windows preview.4 | Notes |
|---|---|---|---|
| Tabs, sleeping tabs (R1), session restore of one page, crash recovery (R5) | ✅ | 🟡 | Windows: live WebView2 suite (17 tests); no real-input pass yet |
| Private tabs, profiles, nothing on disk (R4) | ✅ | 🟡 | Spaces and profiles stay behind a flag on both; Windows Space shortcuts are in PR #59 |
| "Can't reach <host>" notice | ✅ | 🟡 | Windows maps the WebView2 error statuses |
| Pop-ups (blocked, allowed), JavaScript dialogs, Basic Auth, certificate warnings, permissions denied | ✅ | 🟡 | |
| Find, page zoom | ✅ | 🟡 | Windows: native `Find()` |
| Downloads (list, cancel, notices) | ✅ | 🟡 | Pause: the Mac offers it only where the server can resume; WebView2 behaviour **?** |
| Default web browser and links from other apps | ✅ | 🟡 | Windows: registration and link handoff (PR #52); the real click path from Outlook, Teams or Explorer is in #55 |
| Picture in picture | ✅ | 🟡 | |
| HTML5 element fullscreen (a video's fullscreen button) | **?** | 🟡 | The Windows side fixed it after the owner found it; the Mac enables element fullscreen but nobody has tried it in Emblem: **to test on the Mac** |
| Print | ✅ | ⬜ | Windows: Ctrl+P in PR #59 |
| Export as PDF, Save Page, Share | ✅ | ⬜ | #24 |
| Reading mode | ✅ | ⬜ | #24 |
| Developer tools (flag on the Mac) | 🟡 | ⬜ | #24 |
| **Shield**: ads and trackers blocked before a page loads | ✅ | ⬜ | #23: needs request filtering on WebView2 (no WebKit content rules there) |
| **Hide part of a page** | ✅ | ⬜ | Part of #23 |
| Passwords (flag, off by default) | 🟡 | ⬜ | #25: Credential Manager and Windows Hello |
| Automatic updates (signed feed) | ✅ (works once the repository is public) | ⬜ | #26 part 2. The "update found" notice is shared code and waits for it |
| Script socket and MCP server (automation, bench) | ✅ | ⬜ | #17 |
| Right-click menu of a page | ✅ ("Open Link in New Tab", "Download Linked File" and friends adjusted) | **?** | Windows uses WebView2's own menu; unchecked |
| Installer, uninstall, shortcuts | ✅ (a zip you drop in `/Applications`) | 🟡 (setup exe and zip, per user) | Windows has no code-signing certificate: SmartScreen warns |
| Update notice from the daily check | ✅ | ⬜ | needs the Windows updater |

## Quality and numbers (not the same on the two)
- **Real-input QA:** the Mac had five passes (about 200 controls, about 25 fixes, one of them a release-blocker introduced by a fix). Windows has had none yet: #55 asks for it before the next pre-release, with Thai input, DPI changes and non-ASCII paths.
- **Idle CPU, one tab:** Mac under 0.1 % (P3e and P4 runs); Windows 1.4 to 1.9 % at 180 Hz after #56 (the rest is `gpui_windows` redrawing on every VSync). Do not put the two next to each other without saying so.
- **Cold start:** Mac about 354 ms (P3e and P4 runs, before the 0.1.0 fixes); Windows window visible about 299 ms and first page about 430 to 450 ms after #56 (the Windows agent's measurements, one machine). Neither has the repeatable comparison yet (#47 and #54).
- **Release state:** Mac `v0.1.0` is a release (the repository is private, so the updater cannot reach it yet); Windows is a pre-release series.

## How a Windows change is checked from the Mac
Each PR lists the shared files it touches ("Needs Mac verify"). The Mac side runs `cargo fmt --check`, `cargo clippy --workspace --all-targets -D warnings` and `cargo xtask verify` on the PR head, reads the shared diff (the Mac keymap must not change), then merges when the owner has said so. A pre-release is audited from its published assets (hashes, no user name or build path in the exe, `/` in the zip, no BOM, the tag on `main`, built after the tagged commit).
