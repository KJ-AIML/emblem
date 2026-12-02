# Mac and Windows: one browser, two platforms

Updated 2026-12-02 against `main` `d11e087` (Mac `0.1.1` published; Windows pre-release `v0.1.0-win-preview.4`, with PRs #59, #60 and #63 merged since). Keep it current: this file is the baseline the two sides are held to.

Emblem is **one** GPUI app (`apps/emblem`, the engine, the domain crates) on two page engines: WKWebView on the Mac (`emblem-sys-mac`, `emblem-web-wk`) and WebView2 on Windows (`emblem-sys-win`, `emblem-web-wv2`). The two may differ where the operating system forces it. They may not differ by accident, and they may not drift apart unseen. Where they differ, a person decided it and wrote it down here.

## The rules

1. **Every issue and every PR says what the other platform does.** The templates ask (`.github/pull_request_template.md`, `.github/ISSUE_TEMPLATE/`): which platform the change touches (shared code, Mac only, Windows only), and for the other one one of three answers: *same by construction* (shared code, one test runs on both), *checked* (what was run, where), or *not needed because* (the reason, in a sentence). "Not looked at" is not an answer.
2. **A difference is an entry in the registry below**, with its reason: `D-xx` a difference by design, `G-xx` a gap (one side lacks it; the issue that closes it), `B-xx` a bug or a stale text to fix. A new difference that has no entry is a defect of the PR that made it.
3. **A branch on the OS in shared code is kept honest by a gate.** `cargo xtask verify` has a `parity` gate (it runs in both CI jobs): every file of the shared code that contains a `cfg(windows)`, `cfg!(windows)`, `cfg(unix)` or `cfg(target_os = ..)` has a row in `docs/emblem/parity-sites.txt` (path, how many, and the registry ids that explain it). Add or remove a branch and the count no longer matches: the gate stops the PR until the row, and the registry entry it points to, say what each OS does now.
4. **A fix that exists on one side is carried to the other, or the reason is written down.** A bug found on the Mac (or Windows) is checked on the other one the same day; if the other side has it too, the issue is for both. (2026-12-02: the video full-screen black Space was fixed on Windows in #58 and found on the Mac days later; #63.)
5. **Tests.** Shared behaviour has one test, and it runs in both CI jobs (`cargo xtask verify` runs the workspace tests on macOS and on Windows). Behaviour that differs by OS has a test on each OS that pins that OS's side, and the test says which entry it belongs to. What CI cannot run (the real-window suites: Mac `tests/window.rs` and `emblem-web-wk` `wk.rs`, Windows `tests/wv2.rs`) is run by hand before a release, on its own OS, and the result is written in the PR or the devlog.
6. **A release or pre-release re-reads this file.** Before either side publishes, the `G` rows that the release says it has are true, and the `B` rows it leaves open are in the release notes' known issues.

## How a change is checked, in both directions

- **Windows → Mac** (existing): a Windows PR lists the shared files it touches under "Needs Mac verify" in `docs/emblem/windows-status.md`, in its own small commit. The Mac side runs `cargo fmt --check`, `cargo clippy --workspace --all-targets -D warnings` and `cargo xtask verify` on the PR head, reads the shared diff (the Mac keymap must not change), and merges when the owner has said so.
- **Mac → Windows** (the place exists, "Incoming changes" in the same status file; it is now required for every such PR, not only the big merges): a Mac PR that touches shared code, or a feature that exists on both sides, lists what the Windows side must check there, and says in the PR which Windows test covers it (or that none can yet). A Mac-only change (a file of `emblem-sys-mac` or `emblem-web-wk`) says why Windows does not have the problem (for example: Windows hosts the page in a child window; #63 does not apply).
- **Both**: a pre-release is audited from its published assets (hashes, no user name or build path in the binary, `/` in the zip, no BOM, the tag on `main`, built after the tagged commit).

## Registry

Columns: what, what the Mac does, what Windows does, why or which issue. File names are the places to read the code. "Shared" means one codebase draws it on both.

### D: differences by design

| Id | What | Mac | Windows | Why |
|---|---|---|---|---|
| D-01 | Top row of the sidebar | The window's traffic lights, then the Space name as plain text (only with Spaces on); row 38 pt, "+ New Tab" 14 pt below | No lights: a button `[Peel] <Emblem or the Space name> ⌄` that opens the App Menu; row 36 pt, "+ New Tab" 6 pt below | Windows has no traffic lights and no menu bar (P7 S4, "Option A", `ui/win_menu.rs`, `ui/sidebar.rs`, `ui/window.rs`) |
| D-02 | Window buttons | Native lights at (14, 13) | Minimise, Maximise/Restore, Close drawn at the toolbar's right (3 × 36 pt; Snap Layouts through the maximise hit-test; close hover red) | Native chrome of each OS (`ui/win_caption.rs`, `ui/toolbar.rs`) |
| D-03 | Menus | A menu bar: Emblem, File, Edit, View, Tabs, Bookmarks, History, Window, Help | No menu bar: one App Menu of about 20 rows (New Tab, Private Tab, Reopen, History, Bookmarks, Downloads, Find on Page…, Print…, Zoom, sidebar and tab-layout toggles, profile and Space rows, Settings…, Welcome…, Quit). Labels differ ("Find…" / "Find on Page…", "Show All History" / "History") | Windows has no global menu bar (`ui/win_menu.rs`, `menu.rs`). Menu items that have no Windows row are G-07 |
| D-04 | Folded sidebar, tabs on top, narrow window | Toolbar starts after the lights' room | A compact Peel button leads the toolbar or the strip; the caption buttons reserve 108 pt on the right, so with the sidebar open the address pill needs a 600 pt window (520 pt with it folded) | Same as D-01 and D-02 (`ui/window.rs`, tests there) |
| D-05 | Sidebar foot | Downloads button and Space dots | A Settings gear besides, so fewer Space dots fit | Windows has no Settings item in a menu bar (`ui/foot.rs`) |
| D-06 | Keyboard map | `Keymap::default()` (⌘) | `Keymap::for_pc()`: ⌘ becomes Ctrl; Space 1–9 on Alt+1–9 (Ctrl+1–9 is tabs); Space prev/next on Ctrl+Alt+←/→; Quit Ctrl+Shift+Q; no Hide, Hide Others, Minimise; extras F5, Ctrl+F5, Alt+←/→ (WebView2 accelerator bridge `win_accel.rs`, `app.rs`) | Windows conventions; Ctrl+N would collide (`blueprint/keymap.rs`, `platform.rs`). Open defects: B-02, B-04 |
| D-07 | Text-field keys | ⌥←/→ and ⌘←/→ | those, and Ctrl+←/→ (word), Ctrl+Shift+←/→ | Windows habit (`ui/field.rs`) |
| D-08 | WebView2 is missing | n/a | A window that says "Microsoft Edge WebView2 Runtime is required" with Download and Quit | WebView2 is a runtime the machine may lack (`ui/wv2_missing.rs`) |
| D-09 | Page hosting and engine lifetime | Page `NSView`s in an `EmblemPageContainer` under the GPUI view; rounded by a clip; overlays are child `NSPanel`s | Page child `HWND`s under the GPUI window in physical pixels; rounded by `SetWindowRgn`; overlays are owned popups; the engine is pre-warmed at start and shut down cleanly | Two window systems (`emblem-sys-*/host_view.rs`, `overlay.rs`; `platform.rs`, `wiring.rs`) |
| D-10 | HTML5 element fullscreen (a video's full-screen button) | WebKit makes a full-screen window (a Space of its own); `HostView::place` leaves the page view alone while WebKit holds it (#63); the old window shows WebKit's "Click to Exit Full Screen" | `HostView` expands the child window borderless over the monitor and hides the taskbar; Esc comes back (#58) | Same result (the video fills the screen, Esc returns), the mechanism is the OS's |
| D-11 | Mechanisms with the same result | Picture in picture and find through WebKit scripts in an isolated world; `EraseStore` by `removeDataStoreForIdentifier`; the page's own scripts in the "Emblem" content world | Picture in picture through CDP; native `Find()`; `ClearBrowsingDataAll` and profile delete; scripts run in the main world (`isolated_world: false`) | WebView2 has no isolated worlds (plan decision 11) |
| D-12 | Print | The system print sheet (`NSPrintOperation`) | WebView2's print preview (`ShowPrintUI`) | Each engine's own UI (`Ctrl+P`, PR #59) |
| D-13 | Downloads and progress | Progress polled twice a second; the Dock tile shows the count and a bar; Pause only where the server can resume | Events from WebView2; the taskbar shows a bar only, no count; Pause is always offered | Each engine's API (`web-wk/download.rs`, `web-wv2/download.rs`, `sys-*/dock.rs`). Pause on a server that cannot resume: to check on Windows (B-07) |
| D-14 | Memory pressure and process numbers | libdispatch pressure source; `phys_footprint` | Low-memory notification plus a 60 s escalator; private working set | Different OS counters. Do not put the two benchmark numbers side by side without saying so |
| D-15 | Default browser, second launch, links | Info.plist URL and document types; LaunchServices hands links to the running app; a link on the command line at cold launch is not used | Registration in the installer (per user); a second launch hands its links to the first through a hidden message window; command-line links open at start; `C:\…` paths become `file:///` | OS mechanisms (`emblem-sys-win/single_instance.rs`, `links.rs`, `main.rs`) |
| D-16 | Profile folder | `~/Library/Application Support/Emblem` | `%LOCALAPPDATA%\Emblem` | OS convention (`emblem-store`, `wiring.rs`) |
| D-17 | Release tooling | `cargo xtask bundle`, `sign-setup`, `icon`, `bench` (macOS only); a signed zip and `appcast.json` | `packaging/windows/*.ps1`, Inno Setup per-user installer and zip; no code-signing certificate yet, so SmartScreen warns | Different toolchains (`xtask/`, `packaging/windows/`) |
| D-18 | Files private to the user | Created with mode 0600 | Inherit the folder's access rules | No POSIX modes on Windows (`emblem-net/fetch.rs`) |
| D-19 | Tests that run on one OS only | POSIX file-locking tests (`profile_tests.rs`), the script-socket tests, `update_flow_tests`, the real-window suites `tests/window.rs` and `wk.rs` (by hand) | Windows path and drive-letter tests, `tests/wv2.rs` (by hand); the layout tests carry the Windows numbers only where they branch (`ui/window.rs`) | Each test needs its OS. What is not covered is B-05 |

### G: gaps (one side lacks it)

| Id | What | Mac | Windows | Tracked |
|---|---|---|---|---|
| G-01 | Shield (ads and trackers) and "Hide part of a page" | done | `InstallRules`, `SetHidden` are silent no-ops; picking a part to hide is an error; nothing tells the person | #23 |
| G-02 | Page tools | Reading mode, Save Page, Export as PDF, Web Inspector, Pause media, Reload from origin, Share, file panels (bookmark import and export, Welcome's import step) | "unsupported on Windows", no-ops, or cancelled panels; the Welcome step is hidden (`CAN_PICK_FILE`) | #24 |
| G-03 | Passwords (flag, off by default) | Keychain, Touch ID, concealed clipboard, CSV import, move to Trash | Unavailable; an in-memory fallback is logged; Windows Hello not there | #25 |
| G-04 | Automatic updates | Signed feed, daily check, "Version X is ready" (works once the repository is public) | Not there: no bundle facts, "updates off" | #26 part 2 |
| G-05 | Script socket, `emblem-mcp`, `emblem-bench` | Unix socket | None; the tools say "comes with P7 W1b"; the `script_socket` setting does nothing | #17 |
| G-06 | Recent-tab switcher (Ctrl+Tab held) | A key monitor | The monitor is an empty stub: the switch ends at once | #65 |
| G-07 | Menu-only commands | About, Check for Updates, Help search, History and Bookmarks lists, Pin and Unpin, Rename Tab, Close Other Tabs, Copy as Markdown Link, Share, Save Page, Export PDF, Move Tab to Space | No row in the App Menu and no key | #65 |
| G-08 | A sleeping tab waking | Restores history, scroll position and a snapshot picture | Restores the address only | #65; the plan promised more (`web-wv2` `Nap`) |
| G-09 | Links and the page's right-click menu | ⌘-click and middle-click open a background tab; the page menu is rewritten ("Open Link in New Tab", "Download Linked File") | WebView2's own menu; no background-tab handling (`background` is always false) | #65 |
| G-10 | Private tabs | A fresh data store per private tab (or its opener's) | One InPrivate profile for the window (plan decision 10); `share_store_with` is ignored | by design of the plan; the effect's doc still says the Mac rule (B-06) |
| G-11 | Page icons | All `<link rel=icon>` and touch icons (up to 16) | One favicon from WebView2 | #65 |
| G-12 | Small OS facts | The app that opens a link scheme is named in the "Open X?" prompt; the Reduce Motion setting is followed | The scheme is shown instead; Reduce Motion is always off | W5/W6 |
| G-13 | Capability gating | Capabilities are probed and gate commands (`pip`, `inspector`, sign-in forms) | `content_rules`, `isolated_world`, `session_state` and others are declared and read by nothing, so a command that cannot work still succeeds and the effect fails silently (`last_effect_errors` only) | #65 (see B-03) |

### B: bugs and stale texts to fix

All tracked in #65.

| Id | What | Where | Fix |
|---|---|---|---|
| B-01 | Mac wording and glyphs in shared text shown on Windows: "Press ⌘S", "⌥⌘I", "⌘K", "⌃Tab", "⇧⌘R", "Choose View > Move Tabs to the Sidebar" (Windows has no View menu), "your Mac's keychain", "this Mac", "Show in Finder", "this version of macOS cannot hide parts of a page", the Welcome preview's Mac traffic-light dots | `blueprint/flags.rs`, `ui/window.rs`, `ui/notice.rs`, `ui/foot.rs`, `ui/pages/{welcome,downloads,hidden}.rs`, `ui/curtain.rs` | One per-OS table of the key names and words the texts read from |
| B-02 | Ctrl+F5 and Ctrl+Alt+R on Windows run "reload from origin", which the engine answers with "unsupported on Windows" | `app.rs`, `win_accel.rs`, `web-wv2/lib.rs` | Map them to a plain reload until `ReloadFromOrigin` exists |
| B-03 | Controls that do nothing on Windows (read in the code, not guessed): the Settings switches Web Inspector and Passwords (off by default; the commands say unavailable) and the script-socket switch can be turned on and have no effect, and their help is in Mac words; Reading mode (Ctrl+Shift+R) runs an effect that fails silently (G-13). *Fixed here: the Bookmarks page's Import… and Export… buttons are not shown where the OS has no file panels (`CAN_PICK_FILE`).* Hide part of a page shows a notice in Mac words (B-01); Share, Save Page and Export PDF have no Windows entry at all (G-07) | `blueprint/flags.rs`, `ui/pages/settings.rs`, menus | Hide a switch whose capability is missing, or say "not on Windows yet", driven by the capabilities (G-13) |
| B-04 | Windows menu hints are typed by hand and no test ties them to the keymap; F5, Ctrl+F5, Alt+←/→ are written twice (`app.rs`, `win_accel.rs`) and are not in `Keymap` | `ui/win_menu.rs`, `ui/space_menu.rs` | Build the hints from `Keymap::for_pc()`, one test that compares |
| B-05 | `layout::plan` and its tests carry the Mac numbers only (78 and 38 pt); Windows is patched in `window.rs` and `sidebar.rs`; the sidebar header, the caption buttons and the foot's gear have no test | `ui/layout.rs`, `ui/window.rs` | A Windows variant of the plan and a test that compares the two |
| B-06 | Texts that no longer say what the code does: the Windows release-notes template lists downloads and Print as "NOT included"; the `CreateView` effect describes only the Mac's private-store rule; the `Screenshot` effect says `O_NOFOLLOW` and a temp file, Windows writes directly; Windows declares `user_scripts_at_start: true` and registers nothing; `kill_for_test` is true outside test worlds (the effect checks) | `packaging/windows/build-release.ps1`, `engine/effects.rs`, `web-wv2/lib.rs` | Correct the texts or the code |
| B-07 | Small Windows engine differences nobody wrote down: `pip_active` is a cached flag (a page-started Picture in picture is not seen); the page title is not clipped to 1,000 characters; the Find fallback leaves its query in a page-readable global; `activate_pid` does not check that the process is Emblem; Pause is always offered for a download | `web-wv2/`, `sys-win/app.rs` | Decide each: fix, or move to D with a reason |

## Per feature, as of now

Legend: ✅ done and driven at least once · 🟡 done in code, not driven with real input yet · ⬜ not there · **?** unknown.

| Feature | Mac 0.1.1 | Windows (main, after preview.4) | Entry |
|---|---|---|---|
| Tabs, sleeping tabs (R1), session restore of one page, crash recovery (R5) | ✅ | 🟡 (a sleeping tab keeps only its address) | G-08 |
| Private tabs, profiles, nothing on disk (R4) | ✅ | 🟡 | G-10 |
| "Can't reach <host>" notice | ✅ | 🟡 | |
| Pop-ups, JavaScript dialogs, Basic Auth, certificate warnings, permissions denied | ✅ | 🟡 | |
| Find, page zoom | ✅ | 🟡 | D-11 |
| Downloads (list, cancel, notices) | ✅ | 🟡 | D-13 |
| Default web browser and links from other apps | ✅ | 🟡 | D-15 |
| Picture in picture | ✅ | 🟡 | D-11 |
| HTML5 element fullscreen (a video's full-screen button) | ✅ (#63, checked by the owner on real YouTube 2026-12-02, Esc included) | 🟡 (#58) | D-10 |
| Print | ✅ | 🟡 | D-12 |
| Export as PDF, Save Page, Share, Reading mode, Developer tools | ✅ (Developer tools behind a flag) | ⬜ | G-02 |
| Shield, Hide part of a page | ✅ | ⬜ | G-01 |
| Passwords (flag, off by default) | 🟡 | ⬜ | G-03 |
| Automatic updates | ✅ (once the repository is public) | ⬜ | G-04 |
| Script socket, MCP, bench | ✅ | ⬜ | G-05 |
| Right-click menu of a page | ✅ (adjusted) | **?** (WebView2's own) | G-09 |
| Installer, uninstall, shortcuts | ✅ (a zip you drop in `/Applications`) | 🟡 (setup exe and zip, per user; SmartScreen warns) | D-17 |
| Update notice from the daily check | ✅ (new in 0.1.1) | ⬜ | G-04 |
| New Tab customisation (drawer, backgrounds, local wallpaper, pinned and hidden shortcuts) | ✅ (driven on the Mac 2026-12-02) | 🟡 (the Windows agent's smoke launch only) | Shared code, PR #60. Four follow-ups on #42 |

**What is shared is written once, but what has been driven with real input is Mac only** (five passes on the Mac, none yet on Windows: issue #55).

## Quality and numbers (not the same on the two)
- **Real-input QA:** the Mac had five passes (about 200 controls, about 25 fixes, one of them a release-blocker introduced by a fix). Windows has had none yet: #55 asks for it before the next pre-release, with Thai input, DPI changes and non-ASCII paths.
- **Idle CPU, one tab:** Mac under 0.1 %; Windows 1.4 to 1.9 % at 180 Hz after #56 (the rest is `gpui_windows` redrawing on every VSync). Do not put the two next to each other without saying so (D-14).
- **Cold start:** Mac about 354 ms; Windows window visible about 299 ms and first page about 430 to 450 ms after #56 (one machine). Neither has the repeatable comparison yet (#47 and #54).
- **CI:** both jobs now run on GitHub's runners (they failed at once on billing before). `cargo xtask verify` fails on both on one wall-clock test, `rank_perf` (#64), which is not from any change.
