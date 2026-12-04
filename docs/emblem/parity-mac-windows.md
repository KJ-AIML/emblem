# Mac and Windows: one browser, two platforms

Updated 2026-12-03 against `main` `22c89e2` (Mac `0.1.1` published; Windows pre-release `v0.1.0-win-preview.4`, PRs #59–#67 merged, and `win/polish-and-parity-gaps` closing `G-06`, `G-11`, `#42` New Tab polish, and advancing `G-07`/`G-08`/`G-09`/`G-13`). Keep it current: this file is the baseline the two sides are held to.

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
| D-01 | Top row of the sidebar | The window's traffic lights, then a button `[Peel] <Space name> ⌄` (only with Spaces on) that opens the Spaces menu, the foot chevron's; row 38 pt, "+ New Tab" 14 pt below | No lights: a button `[Peel] <Emblem or the Space name> ⌄` that opens the App Menu; row 36 pt, "+ New Tab" 6 pt below | The look is one (`sidebar::header_button`); the menu differs because Windows has no traffic lights and no menu bar, so the App Menu stands in for it (P7 S4, "Option A", `ui/win_menu.rs`, `ui/sidebar.rs`, `ui/window.rs`, `foot::open_space_menu`). The Mac's was plain text until 2026-12-03 |
| D-02 | Window buttons | Native lights at (14, 13) | Minimise, Maximise/Restore, Close drawn at the toolbar's right (3 × 36 pt; Snap Layouts through the maximise hit-test; close hover red) | Native chrome of each OS (`ui/win_caption.rs`, `ui/toolbar.rs`) |
| D-03 | Menus | A menu bar: Emblem, File, Edit, View, Tabs, Bookmarks, History, Window, Help | No menu bar: one App Menu (~28 rows: New Tab, Private Tab, Reopen, Pin/Unpin Tab, Duplicate Tab, Rename Tab…, Close Other Tabs, Copy Clean Link, Copy as Markdown Link, Move Tab to Space, History, Bookmarks, Downloads, Find on Page…, Print…, Zoom, sidebar and tab-layout toggles, profile and Space rows, Settings…, Welcome…, Quit). Labels differ ("Find…" / "Find on Page…", "Show All History" / "History") | Windows has no global menu bar (`ui/win_menu.rs`, `menu.rs`). Remaining Mac-only items are tracked in G-07 |
| D-04 | Folded sidebar, tabs on top, narrow window | Toolbar starts after the lights' room | A compact Peel button leads the toolbar or the strip; the caption buttons reserve 108 pt on the right, so with the sidebar open the address pill needs a 600 pt window (520 pt with it folded) | Same as D-01 and D-02 (`ui/layout.rs` `Chrome::{Mac, Windows}`, `ui/sidebar.rs`, `ui/win_caption.rs`, `ui/window.rs`, tested for both OSes) |
| D-05 | Sidebar foot | Downloads button, Settings gear, Space dots | the same | Retired 2026-12-03: the Mac had no gear before; both bars come from `foot::FootModel::bar_layout` now (`ui/foot.rs`). The id stays so older notes still read |
| D-06 | Keyboard map | `Keymap::default()` (⌘) | `Keymap::for_pc()`: ⌘ becomes Ctrl; Space 1–9 on Alt+1–9 (Ctrl+1–9 is tabs); Space prev/next on Ctrl+Alt+←/→; Quit Ctrl+Shift+Q; no Hide, Hide Others, Minimise; extras F5, Ctrl+F5 (`ReloadFromOrigin`), Alt+←/→ (single table `win_accel::WINDOWS_EXTRAS`, `app.rs`; menu hints derived from `Keymap::for_pc()` in `ui/win_menu.rs`, `ui/space_menu.rs`) | Windows conventions; Ctrl+N would collide (`blueprint/keymap.rs`, `platform.rs`) |
| D-07 | Text-field keys | ⌥←/→ and ⌘←/→ | those, and Ctrl+←/→ (word), Ctrl+Shift+←/→ | Windows habit (`ui/field.rs`) |
| D-08 | WebView2 is missing | n/a | A window that says "Microsoft Edge WebView2 Runtime is required" with Download and Quit | WebView2 is a runtime the machine may lack (`ui/wv2_missing.rs`) |
| D-09 | Page hosting and engine lifetime | Page `NSView`s in an `EmblemPageContainer` under the GPUI view; rounded by a clip; overlays are child `NSPanel`s | Page child `HWND`s under the GPUI window in physical pixels; rounded by `SetWindowRgn`; overlays are owned popups; the engine is pre-warmed at start and shut down cleanly | Two window systems (`emblem-sys-*/host_view.rs`, `overlay.rs`; `platform.rs`, `wiring.rs`) |
| D-10 | HTML5 element fullscreen (a video's full-screen button) | WebKit makes a full-screen window (a Space of its own); `HostView::place` leaves the page view alone while WebKit holds it (#63); the old window shows WebKit's "Click to Exit Full Screen" | `HostView` expands the child window borderless over the monitor and hides the taskbar; Esc comes back (#58) | Same result (the video fills the screen, Esc returns), the mechanism is the OS's |
| D-11 | Mechanisms with the same result | Picture in picture and find through WebKit scripts in an isolated world; live `_isPictureInPictureActive` query; `EraseStore` by `removeDataStoreForIdentifier`; the page's own scripts in the "Emblem" content world | Picture in picture, multi-icon `<link rel=icon>` collection (`collect.rs`), and sleeping-tab scroll capture/restore (`scroll.rs`) through per-request isolated CDP worlds (`Page.createIsolatedWorld`, zero document-start injection); cached `pip_active` flag because WebView2 has no synchronous COM PiP property; native `Find()` (fallback match index kept in Rust, never in a page global); `ReloadFromOrigin` via CDP `Page.reload({"ignoreCache":true})`; `ClearBrowsingDataAll` and profile delete; persistent document-start rules/scripts not enabled yet (`user_scripts_at_start: false`, `isolated_world: false`) | WebView2 API differences (plan decision 11) |
| D-12 | Print | The system print sheet (`NSPrintOperation`) | WebView2's print preview (`ShowPrintUI`) | Each engine's own UI (`Ctrl+P`, PR #59) |
| D-13 | Downloads and progress | Progress polled twice a second; the Dock tile shows the count and a bar; Pause only where the server can resume | Events from WebView2; the taskbar shows a bar only, no count; Pause is always offered because `ICoreWebView2DownloadStartingEventArgs` does not expose `Accept-Ranges`/`ETag` and `CanResume()` is meaningful only after `INTERRUPTED` (pausing a non-resumable download emits `DownloadFailed { resumable: false }` and shows the server-refused notice) | Each engine's API (`web-wk/download.rs`, `web-wv2/download.rs`, `sys-*/dock.rs`) |
| D-14 | Memory pressure and process numbers | libdispatch pressure source; `phys_footprint` | Low-memory notification plus a 60 s escalator; private working set | Different OS counters. Do not put the two benchmark numbers side by side without saying so |
| D-15 | Default browser, second launch, links | Info.plist URL and document types; LaunchServices hands links to the running app; a link on the command line at cold launch is not used | Registration in the installer (per user); a second launch hands its links to the first through a hidden message window; command-line links open at start; `C:\…` paths become `file:///` | OS mechanisms (`emblem-sys-win/single_instance.rs`, `links.rs`, `main.rs`) |
| D-16 | Profile folder | `~/Library/Application Support/Emblem` | `%LOCALAPPDATA%\Emblem` | OS convention (`emblem-store`, `wiring.rs`) |
| D-17 | Release tooling | `cargo xtask bundle`, `sign-setup`, `icon`, `bench` (macOS only); a signed zip and `appcast.json` | `packaging/windows/*.ps1`, Inno Setup per-user installer and zip; no code-signing certificate yet, so SmartScreen warns | Different toolchains (`xtask/`, `packaging/windows/`) |
| D-18 | Files private to the user | Created with mode 0600 | Inherit the folder's access rules | No POSIX modes on Windows (`emblem-net/fetch.rs`) |
| D-19 | Tests that run on one OS only | POSIX file-locking tests (`profile_tests.rs`), the script-socket tests, `update_flow_tests`, the real-window suites `tests/window.rs` and `wk.rs` (by hand) | Windows path and drive-letter tests, `tests/wv2.rs` (by hand); layout tests run both `Chrome::Mac` and `Chrome::Windows` on every OS (`ui/layout.rs`, `ui/window.rs`) | Each platform test needs its OS |
| D-20 | OS-native wording, shortcut labels, and Welcome preview chrome | Mac copy (`⌘`/`⌥`/`⌃`/`⇧`, Finder, `View >`, "this Mac", keychain, `"Press Return..."`) and Welcome Screen 2 traffic-light dots | PC copy (`Ctrl`/`Alt`/`Shift`, Explorer, Emblem menu, "this PC", Windows Credential Manager, `"Press Enter..."`) and Welcome Screen 2 Peel + caption chrome | Native OS wording and chrome (`ui/os_copy.rs`, `ui/pages/{welcome,newtab,settings}.rs`, `ui/notice.rs`, `ui/foot.rs`, `ui/window.rs`, `ui/space_forms.rs`, `ui/pages/{downloads,hidden,passwords}.rs`) |

### G: gaps (one side lacks it)

| Id | What | Mac | Windows | Tracked |
|---|---|---|---|---|
| G-01 | Shield (ads and trackers) and "Hide part of a page" | done | `InstallRules`, `SetHidden` are silent no-ops; picking a part to hide is an error; nothing tells the person | #23 |
| G-02 | Page tools | Reading mode, Save Page, Export as PDF, Web Inspector, Pause media, Share, file panels (bookmark import and export, Welcome's import step) | "unsupported on Windows", no-ops, or cancelled panels; the Welcome step and Bookmarks Import/Export are hidden (`CAN_PICK_FILE`); Reload from origin works via CDP (`Page.reload`) | #24 |
| G-03 | Passwords (flag, off by default) | Keychain, Touch ID, concealed clipboard, CSV import, move to Trash | Unavailable; an in-memory fallback is logged; Windows Hello not there | #25 |
| G-04 | Automatic updates | Signed feed, daily check, "Version X is ready" (works once the repository is public) | Not there: no bundle facts, "updates off" | #26 part 2 |
| G-05 | Script socket, `emblem-mcp`, `emblem-bench` | Unix socket | None; the tools say "comes with P7 W1b"; `script_socket` is dimmed in Settings (`HAS_SCRIPT_SOCKET`) | #17 |
| G-06 | Recent-tab switcher (Ctrl+Tab held) | A key monitor | **done:** `emblem-sys-win::key_watch` installs transient `WH_KEYBOARD_LL` + `WH_MOUSE_LL` hooks only while switching (zero hooks at rest, guarded by `trampoline::guard`) | #65 (closed) |
| G-07 | Menu-only commands | About, Check for Updates, Help search, History and Bookmarks lists, Pin and Unpin, Rename Tab, Close Other Tabs, Copy as Markdown Link, Share, Save Page, Export PDF, Move Tab to Space | **partial:** Pin/Unpin Tab, Duplicate Tab, Rename Tab…, Close Other Tabs, Copy Clean Link, Copy as Markdown Link, and Move Tab to Space are now in `ui/win_menu.rs`; remaining items are G-02/G-04 (`Share`, `Save Page`, `Export PDF`, `Check for Updates`) or menu-bar lists (`History`/`Bookmarks` submenus, `About`, `Help search`) | #65 |
| G-08 | A sleeping tab waking | Restores history, scroll position and a snapshot picture | **partial (ADR-001 §4 ceiling for history):** restores address and CSS scroll position (`emblem-web-wv2::scroll` via retiring view + isolated CDP); WebView2 lacks `interactionState` back/forward history export (`session_state: false`), and an in-memory snapshot cover still waits for a polish slice | #65 |
| G-09 | Links and the page's right-click menu | ⌘-click and middle-click open a background tab; the page menu is rewritten ("Open Link in New Tab", "Download Linked File") | **partial:** `Ctrl`-click and middle-click open background tabs (`gesture::is_background_open`); `emblem-web-wv2::context_menu` drops Edge-only/broken items and adds "Open Link / Image / Video / Audio in New Tab" plus safe link/media saving into Emblem downloads. Emblem draws the menu itself (a native Windows popup built from WebView2's item list: `Handled` + deferral + `SelectedCommandId`), so like the Mac it trusts a save only when Save is picked, never when the menu opens. Difference left: WebView2's "Save link as" shows a Save As picker first (the file still lands in Emblem's downloads folder); the Mac saves straight away | #65 |
| G-10 | Private tabs | A fresh data store per private tab (or its opener's) | One InPrivate profile for the window (plan decision 10); `share_store_with` is ignored | by design of the plan (`engine/effects.rs` updated) |
| G-11 | Page icons | All `<link rel=icon>` and touch icons (up to 16) | **done:** `emblem-web-wv2::collect` reads all `<link rel=icon>` and `apple-touch-icon` links (up to 16) in an isolated CDP world for non-private adopted tabs, with `FaviconUri` fallback | #65 (closed) |
| G-12 | Small OS facts | The app that opens a link scheme is named in the "Open X?" prompt; the Reduce Motion setting is followed | The scheme is shown instead; Reduce Motion is always off | W5/W6 |
| G-13 | Capability gating | Capabilities are probed and gate commands (`pip`, `inspector`, sign-in forms) | **done (audited):** `isolated_world`, `content_rules`, `kill_for_test`, `host_style_sheets`, `pip`, `inspector`, and `sign_in_forms` gate commands/Settings; `session_state == false` intentionally keeps `RestoreView` fallback (URL + scroll position, ADR-001 §4); `user_scripts_at_start == false` waits for W3; `passkeys == false` is P4b on both OSes | #65 (closed) |

### B: bugs and stale texts to fix

All tracked in #65. B-01 through B-07 are resolved (#67, merged `22c89e2`, Mac verified 2026-12-03):

| Id | What | Where | Status |
|---|---|---|---|
| B-01 | Mac wording and glyphs in shared text shown on Windows + Welcome preview traffic lights | `ui/os_copy.rs`, `ui/{window,notice,foot,space_forms}.rs`, `ui/pages/{welcome,downloads,hidden,passwords,settings}.rs` | Fixed (`D-20`): central `os_copy` table + `PreviewChrome::{Mac, Windows}` + zero-Mac-words test over every Settings field |
| B-02 | Ctrl+F5 and Ctrl+Alt+R on Windows called unsupported `ReloadFromOrigin` | `web-wv2/src/{lib,view}.rs`, `web-wv2/tests/wv2.rs` | Fixed: wired `Effect::ReloadFromOrigin` to CDP `Page.reload({"ignoreCache":true})` with live `wv2.rs` proof |
| B-03 | Controls that did nothing on Windows (Settings Web Inspector, Passwords, Script socket, Shield; `reader.toggle` silent fail; Bookmarks Import/Export) | `domain/state.rs`, `engine/cmds/reader.rs`, `platform.rs`, `ui/pages/{settings,passwords,bookmarks}.rs` | Fixed: Bookmarks Import/Export hidden via `CAN_PICK_FILE` (#66); `reader.toggle` gated on `reader_missing` (`G-13`); Settings dims unsupported rows with "Not available on Windows yet" via `Availability` |
| B-04 | Windows menu hints typed by hand; F5/Ctrl+F5/Alt+←/→ duplicated across `app.rs` and `win_accel.rs` | `win_accel.rs`, `app.rs`, `ui/{win_menu,space_menu}.rs` | Fixed: single `WINDOWS_EXTRAS` table + `win_menu` / `space_menu` hints derived from `Keymap::for_pc()` with schema/collision/hint tests |
| B-05 | `layout::plan` carried Mac numbers only; Windows chrome patched in `window.rs` without layout tests | `ui/{layout,sidebar,win_caption,foot,window}.rs` | Fixed: `layout::plan_for(..., Chrome::{Mac, Windows})`, `sidebar::top_row_metrics`, `win_caption::buttons`, `foot::bar_layout`, cross-OS unit tests (cut 7 scattered `cfg!(windows)` sites) |
| B-06 | Stale docs/release notes/capabilities (`build-release.ps1`, `CreateView`/`Screenshot` docs, `user_scripts_at_start`, `kill_for_test` outside test worlds) | `packaging/windows/build-release.ps1`, `engine/effects.rs`, `web-wv2/src/{lib,snapshot}.rs` | Fixed: updated release-notes template and effect docs; `write_screenshot` uses atomic temp-file rename + symlink refusal; `user_scripts_at_start: false`; `kill_for_test: world.is_test()` |
| B-07 | Undocumented Windows engine differences (`pip_active`, 1,000-char title clip, Find fallback global, `activate_pid`, Download Pause) | `web-wv2/src/{view,find}.rs`, `sys-win/src/app.rs`, `parity-mac-windows.md` | Fixed: clipped titles to 1,000 chars, moved Find fallback index out of page global into Rust (R4), verified `emblem.exe` before `activate_pid`, documented `pip_active` (`D-11`) and Download Pause (`D-13`) |

## Per feature, as of now

Legend: ✅ done and driven at least once · 🟡 done in code, not driven with real input yet · ⬜ not there · **?** unknown.

| Feature | Mac 0.1.1 | Windows (main, after preview.4) | Entry |
|---|---|---|---|
| Tabs, sleeping tabs (R1), session restore of one page, crash recovery (R5) | ✅ | 🟡 (restores URL + scroll position; back/forward + cover picture remain Mac-only) | G-08 |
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
| Right-click menu of a page | ✅ (adjusted) | 🟡 (adjusted via `ContextMenuRequested`; background tabs on `Ctrl`/middle-click) | G-09 |
| Installer, uninstall, shortcuts | ✅ (a zip you drop in `/Applications`) | 🟡 (setup exe and zip, per user; SmartScreen warns) | D-17 |
| Update notice from the daily check | ✅ (new in 0.1.1) | ⬜ | G-04 |
| New Tab customisation (drawer, backgrounds, local wallpaper, pinned and hidden shortcuts) | ✅ (driven on the Mac 2026-12-02) | 🟡 (follow-ups from #42 resolved: classic 2×4 at rest, legible dark pill over photos, 8192×8192 header check) | Shared code, PR #60 |

**What is shared is written once; Mac has had five full manual passes, while Windows has now completed its first scripted & visual desktop QA pass plus live WebView2 suite (`docs/emblem/windows-qa-2026-12-03.md`), with physical keyboard/mouse/IME desktop checks still waiting on an unlocked user session (issue #55).**

## Quality and numbers (not the same on the two)
- **Real-input QA:** the Mac had five passes (about 200 controls, about 25 fixes, one of them a release-blocker introduced by a fix). On Windows (`docs/emblem/windows-qa-2026-12-03.md`), scripted launch/IPC/geometry/session-restore checks on release `emblem.exe --world qa-win` plus `PrintWindow` visual inspection caught and fixed one Mac-only hint (`D-20` `newtab_hint`: `"Press Return..."` -> `"Press Enter..."`), while physical `SendInput` keyboard/mouse interaction, multi-monitor DPI switches, Win10 22H2, and Thai IME candidate-window composition remain blocked by agent sandbox desktop isolation (`#55`).
- **Idle CPU, one tab:** Mac under 0.1 %; Windows 1.4 to 1.9 % at 180 Hz after #56 (the rest is `gpui_windows` redrawing on every VSync). Do not put the two next to each other without saying so (D-14).
- **Cold start:** Mac about 354 ms; Windows window visible about 299 ms and first page about 430 to 450 ms after #56 (one machine). Neither has the repeatable comparison yet (#47 and #54).
- **CI:** both jobs now run on GitHub's runners (they failed at once on billing before). `cargo xtask verify` fails on both on one wall-clock test, `rank_perf` (#64), which is not from any change.
