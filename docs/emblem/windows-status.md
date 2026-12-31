# Emblem on Windows: status

Updated: 2026-12-03 by the Windows agent (Gemini); this head and the table below are from that day. What came later is in "Incoming changes" further down and in `log/devlog/`; what is missing against the Mac today is in `parity-mac-windows.md`.
Machine: Windows 11 Home 26300, x86_64 (`AMD64`), WebView2 runtime `158.0.4370.45`, Windows SDK `10.0.26100.0` (`rc.exe` + `fxc.exe` present), Visual Studio 2022 Community MSVC `14.44.35207`, `rustc 1.99.0`.
Based on `main`: `22c89e2` (PR #49 S0–S4 at `c43edd9`, PR #51 W4 downloads at `84da713`, PR #52 default browser at `7d206a3`, PR #57 Run-1 bench archive at `0dfc5f5`, PR #56 #53 startup/idle fixes at `db12632`, PR #58 fullscreen & PiP at `1d92873`, PR #59 Print/Spaces/sleep, PR #60 New Tab Atelier Drawer, PR #63 Mac fullscreen, PR #66 Bookmarks `CAN_PICK_FILE` at `1428e71`, PR #62 parity baseline + `parity` gate at `51f006b`, PR #67 `B-01`..`B-07` parity fixes at `22c89e2`).

## Steps (Issue #42 preview order: S0 -> S1 -> S2 -> S3 -> S4 + post-preview)

| Step | Branch | State | Last commit | Notes |
|---|---|---|---|---|
| W0-S | `win/w0-cfg` | merged (`9b7ab76`) | `b66723e` | PR #32 merged (Mac + Windows green, #19 closed). |
| W0-G | `w0g` (Mac) | merged (`83e4dc2`) | `9a5dedb` | PR #34 merged (#20 closed); `scripts/ci-local.ps1` and `cargo xtask verify` verified green on real Windows 11 and GitHub Actions `windows-latest`. |
| W1 (prep) | `win/w1-window` | merged (`9978414`) | `0fb1fb9` | PR #33 merged (Mac + Windows CI green): `b6` (`Keymap::for_pc`), `b1` (`data_root` + `profile_dir_in`), `b7` (`platform.rs` facade + `WkEngine::native_view`). |
| W1 | `win/w1-webview2` | merged (`7d1cba1`) | `86a9760` | PR #35 merged (#21): Windows GPUI window + live WebView2 pages, custom caption buttons, `win_accel` `Ctrl+L` bridge, WebView2-missing fallback, taskbar/Alt+Tab icon from `assets/Emblem.icns`. |
| S0 (sync `main`) | `win/s0-sync-main` | merged (`c43edd9`, PR #49) | `9242bd1` | Synced to `origin/main` `69c06a4` (+61 commits). Fixed the one Windows `LockFileEx` test failure in `profile_tests.rs` (`crash_copy` -> `#[cfg(unix)]` + new cross-platform immediate-commit test via `AppHost::world_write_count`). `scripts/ci-local.ps1` ok (**2,673 passed, 0 failed, 2 ignored**); live `--world s0smoke` green with Peel icon. Mac stack verification green (`3,096 passed, 0 failed`). |
| S1 (W6 setup) | `win/w6-setup` | merged (`c43edd9`, PR #49) | `f3a5fe5` | Windows release packaging & setup (#26 part 1, #42 S1): `windows_subsystem = "windows"` on release, `apps/emblem/build.rs` embedded Peel `.ico` + `VERSIONINFO` from `assets/Emblem.icns`, R9 `Emblem\emblem.exe` installed-app rule, `packaging/windows/` per-user installer + uninstaller + Inno Setup 6 `.iss` + `build-release.ps1` using pre-release tags (`--prerelease`). `scripts/ci-local.ps1` ok (2,675 passed); full zip + setup.exe + sandbox install/upgrade/uninstall verified. |
| S2 / W2-A | `win/w2a-lifecycle-crash-loadfailed` | merged (`c43edd9`, PR #49) | `ffb7a61` | Lifecycle (`SetIsVisible`, `SetMemoryUsageTargetLevel`, sleep/restore preserving `private`/`store`), `WebEvent::LoadFailed` (all 18 WebView2 error statuses), `ProcessFailed` + browser-exit restart + CDP `Page.crash` (`kill_for_test = true`), `EraseStore`, Win32 `pressure` watcher (`LowMemoryResourceNotification` + 60 s escalator), `emblem-sys-win::proc` (`PrivateWorkingSetSize`, `cpu_time_ns`, `process_name`, `children`). `scripts/ci-local.ps1` ok (**2,690 passed, 0 failed, 2 ignored**); live `--world w2asmoke2` green. |
| S2 / W2-B | `win/w2b-popups-dialogs` | merged (`c43edd9`, PR #49) | `3cdc36a` | Pop-ups (`NewWindowRequested` deferrals, `AdoptView`/`RejectView`, `WindowCloseRequested`, `GestureForTest`, `set_popup_sites`), held non-blocking dialogs (`Alert`/`Confirm`/`Prompt`, `BasicAuth`, `CertError` with loopback excuse + per-privacy bypass), `PermissionRequested` deny-all (R6), `LaunchingExternalUriScheme`. `scripts/ci-local.ps1` ok (**2,701 passed, 0 failed, 2 ignored**). |
| S2 / W2-C | `win/w2c-live-tests-and-numbers` | merged (`c43edd9`, PR #49) | `ffd7f09` | Live WebView2 integration suite `tests/wv2.rs` (**11 passed, 0 failed, 84 checks** proving R1/R4/R5, `LoadFailed`, profiles/EraseStore, dialogs, Basic Auth, pop-ups, `ExternalScheme`), runtime fixes (`UNKNOWN` -> `LoadFailure::Other` for `ERR_CONNECTION_REFUSED`, `SetIsBuiltInErrorPageEnabled(false)`), and first Windows 11 release numbers (**278 ms** cold start, **19.45 MiB** own / **89.69 MiB** total 50-tab Private WS, **0.21%** WV2 idle CPU, upstream `gpui_windows` VSync finding at `1.41%`). Completes **S2 / W2 (#22)**. |
| S3 (W4 min) | `win/s3-find-zoom` | merged (`c43edd9`, PR #49) | `27b1523` | Native `ICoreWebView2_28::Find()` (`Effect::Find` / `Effect::FindEnd`, `case`, `word`, `Start`/`Next`/`Prev` via `ActiveMatchIndexChanged`, fallback DOM `indexOf` + `CSS.highlights`, R4 query redaction, clear on navigation) + Basic Auth retry `LoadFinished` race fix + live WebView2 Find (19 checks) and Page Zoom (10 checks) tests. Live suite **13 passed, 0 failed, 113 checks**; `scripts/ci-local.ps1` ok (**2,705 passed, 0 failed, 15 ignored**). Zero shared files touched. |
| S4 (preview) | `win/s4-preview-package` | merged (`c43edd9`, PR #49) | `fbcfb72` | Combined S0 + S1 + S2 + S3 + Windows Option A App Menu + `preview.2` packaging hardening (`--remap-path-prefix`, POSIX `/` zip, clean provenance, UTF-8 no-BOM). Mac verified stack green (`3,096 passed, 0 failed`), owner confirmed `v0.1.0-win-preview.2` on Windows PC. |
| W4 (downloads) | `win/w4-downloads` | merged (`84da713`, PR #51) | `e92091e` | WebView2 downloads (#24 part 1): `ICoreWebView2_4::add_DownloadStarting` (suppresses Edge bubble), `emblem-web-wv2::download` (`WatchDownloads`, `StartDownload`, `PauseDownload`, `ResumeDownload`, `CancelDownload`, `seed_download_ids`, `EraseStore` cancellation, pending popup download adopt/reject, `Content-Disposition` + `downloads::destination` collision avoidance, per-view 16/64 caps, `DialogKind::Download` confirmation with R4 privacy-partitioned site allow-list, `MULTIPLE_AUTOMATIC_DOWNLOADS` routed through Emblem's own gate, `CONNECTION_ABORTED` download-conversion `LoadFailed` suppression) + `emblem-sys-win::dock` `ITaskbarList3` taskbar progress. Zero shared Rust files touched. Live WebView2 suite: **16 passed, 0 failed, 167 checks**; `scripts/ci-local.ps1` ok (**2,722 passed, 0 failed, 18 ignored**). |
| Default browser | `win/default-browser` | merged (`7d206a3`, PR #52) | `253db3a` | Per-user `HKCU` Windows default browser registration (`RegisteredApplications`, `StartMenuInternet\Emblem\Capabilities`, `EmblemURL` / `EmblemHTML` ProgIDs, `OpenWithProgids`, `App Paths`, `SHChangeNotify`) in `Emblem.iss` + `Install-Emblem.ps1`/`Uninstall-Emblem.ps1`; `--` literal separator + positional CLI links in `world_args.rs`; local Windows drive path -> `file:///C:/...` conversion in `links.rs`; single-instance `HWND_MESSAGE` + `WM_COPYDATA` handoff in `emblem-sys-win::single_instance`. Owner confirmed Default Browser works on Windows 11 (`v0.1.0-win-preview.3`). |
| Issue #53 (startup & idle) | `win/issue53-startup-idle` | merged (`db12632`, PR #56) | `0424635` | Eliminates the intermittent ~5.2 s WebView2 first-controller stall (`--disable-component-update`, MicrosoftEdge/WebView2Feedback #5796, R2-aligned: 0/42 outliers); R1-safe launch pre-warm (`prewarm_environment` + `WarmSpare` + synchronous `links::open_initial`), cutting release first-paint `rAF` to **`449.5 ms` cold / `429 ms` warm** (zero `msedgewebview2.exe` on blank/Welcome launch); explicit `WvEngine::shutdown()` (`195.5 ms` unlock, `11.4×` faster); `SWP_SHOWWINDOW`/`WM_SHOWWINDOW` visibility fix; `HostView` `PaintGate` (`1.875%` 20 s idle CPU on 180 Hz; `main` thread `-58%`); `#[cfg(windows)]` gate in `links.rs`. |
| HTML5 fullscreen & PiP | `win/fullscreen-pip` | merged (`1d92873`, PR #58) | `5d3f11a` | Fixes owner-reported YouTube HTML5 fullscreen leaving Emblem sidebar/toolbar and Windows Taskbar visible (`ICoreWebView2::add_ContainsFullScreenElementChanged` -> `HostView::set_element_fullscreen` removing `NonRudeHWND`, calling `ITaskbarList2::MarkFullscreenWindow`, borderless `rcMonitor` expansion, hiding overlays/chrome, restoring normal/maximized `WINDOWPLACEMENT` cleanly on exit/tab-switch/close/`Ctrl+L` with `document.exitFullscreen()` sync); enables Windows Picture-in-Picture (`Capabilities::pip = true`, `Ctrl+Shift+P` `pip.toggle`, `float_on_leave`, `WebEngine::pip_active`) via isolated CDP world (`Page.createIsolatedWorld` + context-scoped `Runtime.addBinding` + `Runtime.evaluate({ userGesture: true })`). Owner verified both on Windows 11 (`v0.1.0-win-preview.4`). |
| Print, Spaces & sleep wake | `win/fix-print-spaces-sleep` | merged (PR #59) | `51f006b` | Fixes dogfooding reports on `v0.1.0-win-preview.4`: `Effect::Print` (`Ctrl+P`) via `ShowPrintUI`, PC Spaces on `Alt+1..9` + `Ctrl+Alt+Left/Right` + sidebar Mouse 4/5, HTTP 4xx/5xx `LoadFailed` fix, wake `seeded_url` & one-shot retry. |
| New Tab Atelier Drawer | `win/newtab-atelier-drawer` | merged (PR #60) | `51f006b` | Owner-approved Concept 01 (`Atelier Drawer`) pure-GPUI New Tab customization: `NewTabSettings`, `window.setNewTab`, local presets + wallpaper upload, Space colour picker, tile pin/hide/undo/add-shortcut. |
| Parity fixes (`B-01`..`B-07`) | `win/parity-fixes-b1-b7` | merged (`22c89e2`, PR #67) | `8780808` | Verified `main` `51f006b` on Windows 11 and closed `B-01`..`B-07` + `G-13` capability gating. `scripts/ci-local.ps1` ok (**2,786 passed, 0 failed, 22 ignored**, `parity ok: 260 OS branches in 33 files, 40 registry entries`); live WebView2 suite **20 passed, 0 failed, 208 checks**. |
| Polish & parity gaps (`#42`, `#55`, `#65`) | `win/polish-and-parity-gaps` | in PR | *(this branch)* | Resolved `#42` New Tab / Welcome follow-ups (`PreviewChrome::top_tab_widths`, zero-unsafe `MAX_WALLPAPER_DIM = 8_192`, `shows_add_tile`, `"Choose"` picker copy, dark pill legibility), closed `G-06` (`emblem-sys-win::key_watch` transient hooks), `G-11` (isolated-world CDP multi-icon collector + R4 private skip), and `G-13` audit, advanced `G-07` (`win_menu.rs` tab actions), `G-08` (scroll capture/restore via deferred controller retire + isolated CDP, ADR-001 §4 history ceiling), and `G-09` (`Ctrl`/middle-click background opens + host-drawn `ContextMenuRequested` menu; a Save pick, not the menu opening, trusts its one URL via `TrustTracker::expect_save_pick`), ran scripted/visual `#55` QA on release `--world qa-win` (fixed `D-20` `newtab_hint`), and fixed overflowing single-line URLs in `TextInput`/`Field` (`field_text::scroll_offset`/`clip_selection_span`, `ContentMask` + `.overflow_hidden()`). `scripts/ci-local.ps1` ok (**2,805 passed, 0 failed, 24 ignored across 53 suites**, `parity ok: 260 OS branches in 33 files, 40 registry entries`); live WebView2 suite **22 passed, 0 failed, 228 checks**. |
| W4 (rest) / W3 / W5 / W6p2 / W1b | — | later | — | Remaining W4 page tools (PDF, DevTools, reader, pause media, share, save dialogs; #24), Shield (#23), passwords (#25), auto-updater (#26 part 2). The script pipe (#17) is merged. |

## Needs Mac verify (shared code)

**Built on the Mac 2026-12-28, not yet run by hand on either (Mac agent, `feat/window-style`):** the window's look can be chosen in Settings > Appearance: Classic (the default, as before), Soft, Space Light, and the strength of the Space's colour.
- Shared code only, no OS branch: `ui/theme.rs` (`Finish`, `frame_colours`, `chrome_theme`, `card_shadows`), `ui/window.rs`, `ui/tab_row.rs`, `ui/foot.rs`, `ui/field.rs`, `ui/pages/settings.rs`, and `window_style` and `tint_strength` in `emblem-blueprint`.
- **Please check on Windows:** Classic looks as it did. In Soft and Space Light the shadow of the page's card shows around a web page (WebView2 must not cover it), its two bottom corners show no patch of another colour, and the caption buttons are readable on every colour. In Settings, Tab, Space, Return and Esc work as before.

**Shared code, 2026-12-30; to check on Windows before the next release (Mac agent, `feat/split-view-default`, ADR-016, #102):** split view is on by default, in old profiles too (once).
- **Please check first, with a real keyboard:** AltGr+N on a layout that types a letter with it (Polish: ń). `match_key` sees Ctrl+Alt+N and has no test for AltGr, so it may split the page in place of the letter. If it does, fix that before a Windows build goes out.
- Then the other rows of #102: Ctrl+Alt+N splits, Ctrl+Left and Ctrl+Right still move by word in text boxes.

**Done on the Mac 2026-12-30; built for Windows, not run there (Mac agent, `feat/mute-tab`, #6, G-19):** Mute Tab, and a speaker on a tab that plays.
- `Effect::SetMuted` is `ICoreWebView2_8::SetIsMuted`, queued like the zoom while a view is being made (`PendingOp::SetMuted`). The Mac only type-checked it.
- **Please check on Windows:** `live_work_a_muted_tab_plays_on_through_a_new_page_and_a_sleep`; then by ear, a playing video: Mute Tab in the tab's menu silences it and it plays on, the speaker on the row and on a pin does the same and neither selects nor closes the tab, a new page in the tab is silent from its first sound, and the mute is there after a relaunch.

**Done on the Mac 2026-12-28; to build on Windows (Mac agent, `feat/8-clear-browsing-data`, #8, G-17):** **Clear…** on the History page clears cookies, site data and the cache too.
- On Windows nothing changes yet: `Capabilities::clear_data` is `false`, the page offers the history's three ranges as before, and `Effect::ClearData` is refused. **Please check** that the page looks as it did.
- **To build it:** `ICoreWebView2Profile2::ClearBrowsingDataInTimeRange` (`ClearBrowsingData` for `since` 0) on the profile of **each** key in `stores`, also one with no view. `cache` is `COREWEBVIEW2_BROWSING_DATA_KINDS_DISK_CACHE`; `cookies` is `ALL_SITE` (check that service workers go with it). Never the kinds for passwords, autofill or history. Send `WebEvent::DataCleared` once, after the last profile's handler, then set the capability.
- **Check there too:** a Basic Auth sign-in must be asked for again after the cookies went, and a file that came a second before the clear must be gone. WebKit needed something extra for both.

**Done on the Mac 2026-12-28; nothing to do on Windows (Mac agent, `feat/80-mac-camera-mic`, #80):** the window shows what uses the camera, the microphone or the screen, with a **Stop**.
- `WebEvent::InUse` and `Effect::StopCapture` are the Mac's. WebView2 keeps sending `Capturing`, so Windows shows nothing (G-16). If you find a way to see a capture end, send `InUse` in its place and the window does the rest.

**Done on the Mac 2026-12-28; open on Windows (Mac agent, `fix/pop-up-from-a-parked-space`, #183):** a page in a Space that is not on screen opens a tab.
- `popup::on_opened` and `Event::TabOpened` (shared code, no OS branch): the tab goes beside its page, in that Space and on its store, in the background. It was thrown away before.
- **Please check on Windows,** with a real page: a button that calls `window.open` or clicks a `target=_blank` link 0.8 s later, and another Space entered in between. The tab must be there on the way back, with its page, and `window.opener` must still work (`PopupHandoff`).

**Checked on the Mac 2026-12-27, for 0.1.6 (Windows agent, `fix/agent-tells-the-truth`):** what `find` and `act` answer.
- `agent_find_refs_script(query, max, ref_prefix)` maps the page before it searches, so `find` needs no snapshot first. `emblem-web-wk/src/agent_frames.rs` passes `""` for the main frame and `f<N>:` for the others.
- `agent.act` answers `url` and `loading` too; `format_agent_act_result` takes the address of before the action. The Mac does not wait for a page to move after a click (G-14), and for a ref in a frame `navigated` is always `false` there.
- **Mac:** the live agent tests pass (one expected the old rule and was changed). `find` with `refs: true` before any snapshot, then `act` on its ref, works in a frame of the same site and of another. Numbers: `log/devlog/2026-12-27-mac-check-0.1.6.md`.

**Done on the Mac 2026-12-28; open on Windows (Mac agent, `fix/navigate-wakes-a-sleeping-tab`, #168):** an agent's `navigate` on a tab with no view loads the page now, in the background.
- Shared code, no OS branch (`loads_now` in `cmds/tab.rs`). For a sleeping tab the web engine gets `DestroyView {snapshot: false}` and then `CreateView` for the same tab, in one go. A load also counts as use of the tab, so the next tick does not put it back to sleep.
- **Please check on Windows:** #168's own steps (`tabs.pressureForTest {"level":"critical"}`, then `navigate`, `wait_for`, `snapshot`), and that the selected tab stays selected.

**Done on the Mac 2026-12-27; open on Windows (Mac agent, `fix/act-says-a-question-waits`, #183):** what an agent is told when its click opens a page's question.
- `Engine::question_came` (shared code, no OS branch): when a page's `alert`, `confirm` or `prompt` comes, a running `agent.act` answers at once with `dialog_opened: true`, and a running `fillForm`, `snapshot`, `findRefs` or `waitFor` answers that the page asks. While it waits, calls that need the page are refused and nothing is sent to it.
- **New for Windows:** the engine now also sends `Effect::AgentCancel` at that moment, not only when a session ends. A click already being sent is finished (`dispatch_cdp_sequence`); a fill stops where it is.
- **Please check on Windows,** with a real page: a button that opens `confirm`; a second click while it waits (it must be refused, and must not be made afterwards); a form whose field opens a question while it is typed; the next click after the answer.

**Checked on the Mac 2026-12-27, with a fix; open on Windows (Windows agent, `fix/agent-thai-consequences`, #176):** which of an agent's actions wait for the person. Shared code only, no OS branch, so the Mac does the same.
- `consequence.rs`: a button's name is matched against Thai words too. `engine/confirm.rs`: OK to a page's `confirm` or `prompt` is held.
- **Mac:** it failed first. A question in a Space that is not on screen got Cancel at once, and the Agent Space usually is not (`dialog::on_dialog`, shared code). Fixed; now Deny leaves it waiting and Allow once answers it (`log/devlog/2026-12-27-question-in-another-space.md`).
- **Please check on Windows,** with Personal on screen and the agent's tab in the Agent Space: the same.

**Checked on the Mac 2026-12-27, but for one point (2026-12-26, Windows agent, `win/agent-rich-text`):** how a field is filled and read back.
- `agent_type.js` (new), `agent_act.js`, `agent_fill_form.js`: every fill is read back; `fillForm` clicks boxes; read-only inputs are refused. `agent_act_script` and `agent_fill_form_script` take `settle`: `false` in `emblem-web-wk`, so rich text is set there as before.
- `Effect::AgentCancel` and `Engine::end_agent_session(.., web, host)`: Stop ends a running fill. `emblem-web-wk` answers `Ok(None)`.
- **Mac:** `act` and `fill_form` both fill a phone field that adds dashes, and both answer an error for a field that refuses the text (`log/devlog/2026-12-27-mac-check-0.1.6.md`).
- **Still to do on the Mac:** try `callAsyncJavaScript` with `settle: true` against `crates/emblem-web-wv2/tests/agent_editor.html`.

**Checked on the Mac 2026-12-27 in a test world; #175 is built, and not run on the real profile (`log/devlog/2026-12-27-mac-agent-real-profile.md`) (2026-12-26, Windows agent, `win/agent-real-profile`):** shared page scripts and the held-call rules. No Mac flag changed.
- `agent_act.js`: a native key is refused when something else has the focus; a click is refused when it would press another control inside the target; an option that is a button or a link is not chosen by `select`. `agent_fill_form.js`: the same for options.
- `agent_facts.js`: three more facts (`editable`, `role`, `origin`) and the form around a web component's button.
- `consequence.rs`, `engine/confirm.rs`: `check`, Space, Enter and `fillForm` on a button are judged as a click; Enter in a text box asks; a frame of another site needs that site's grant.
- **Mac:** Enter, Space and a letter reach a field and a button, and nothing else. On something that takes no focus they are refused, and no key reaches the page (`log/devlog/2026-12-27-mac-check-0.1.6.md`).

**Checked on the Mac 2026-12-27 (2026-12-23, Windows agent, `win/136-script-pipe`, #136 step 1):** the script socket's server and both clients now go through one trait.
- `apps/emblem/src/script_transport.rs` (new): `unix::Unix` holds what was `socket_path`, `bind`, `peer_uid`, `our_uid` and `close` in `script.rs`, unchanged but for their names.
- `apps/emblem/src/script.rs`: no OS branch outside the tests; the tests only a socket file has are in `socket_tests::unix_only`.
- `apps/emblem-mcp`, `apps/emblem-bench`: `sock.rs` (new) holds `getpeereid`, `HOME` and `TMPDIR`.
- **Mac:** clippy and the tests pass (in `scripts/ci-local.sh`), and `emblem-bench --world NAME probe` answers.

**Checked on the Mac (2026-12-23, Windows agent, `win/76-keys-by-position`, #76):** shared lines in `apps/emblem/src/{app.rs,platform.rs,win_accel.rs}`.
- `KeyTable for App::bind` passes each accelerator through `platform::keys::bound`, which on the Mac returns it unchanged.
- `install_keys_and_menus` has one new `cx.intercept_keystrokes`, which compares `platform::keys::layout()` (always 0 on the Mac) and does nothing else there.
- **Mac:** shortcuts as before, and all of them work with the Thai layout (#149, PR #164).

**Open (2026-12-09, Windows agent, `fix/sidebar-swipe-occluder`):** one shared line in `apps/emblem/src/ui/sidebar.rs` `changing()`. The cover over the other Space's layer while the sidebar changes Space is now `.block_mouse_except_scroll()` instead of `.occlude()`.
- **What was wrong:** `.occlude()` ended GPUI's hit test at the cover, so the sidebar's swipe (`.on_scroll`) heard nothing while that layer was under the pointer.
  - With Slide or Fade, one swipe changed Space 2–3 times.
  - With Follow, the drag let go where the incoming layer reached the pointer: near the left edge it never changed Space.
- **Shipped in 0.1.3, not 0.1.2:** Mac `0.1.2` (`fcb557c`) still has `.occlude()`. The fix first ships in `v0.1.3` (tag at `5f705f1`, published 2026-12-11), for the Mac and Windows. The Mac trackpad check below was handed to the owner with a 3-Space test world: synthetic scrolls posted to one process never reach GPUI on the Mac, so a script cannot do it without taking the real cursor.
- **Please check on a Mac trackpad,** with 3 Spaces:
  - Slide, Fade and Follow: one long two-finger swipe on the sidebar changes Space exactly once, the right way.
  - Follow, with the pointer near the sidebar's left edge: the list follows the fingers.
  - Mid-change, a press on the outgoing Space's tab rows does nothing.

  Windows numbers and the test are in `log/devlog/2026-12-09-sidebar-swipe-cover.md`.

**Done 2026-12-03 (Mac controller):** `win/parity-fixes-b1-b7` at `8780808` verified on the Mac and merged as PR #67 (`22c89e2`): `scripts/ci-local.sh` green (fmt, clippy `-D warnings`, `cargo xtask verify` with parity 260 branches / 33 files / 40 registry entries, `cargo deny`, notices), 3,143 tests passed, 0 failed. Keymap, `OsCopy::MAC`, `Chrome::Mac` and the Welcome traffic lights are unchanged. One unintended Mac change was found (Welcome Screen 2 top-tab preview widths 120/104/104 became 112/96/96 on both OSes) and was fixed on the Windows side in #68 (`PreviewChrome::top_tab_widths()`: Mac 120/104/104, Windows 112/96/96). The list below is what was checked.

Shared-code changes on `win/polish-and-parity-gaps`. **These are Mac-visible, not Windows-only** (accepted in the Mac reviews of `a0f8bdd` and `92946ad`):

- **Field clip and scroll (Mac address bar too):** the `Field` is the Mac's address bar, so long text in it, in the New Tab search card and in every `TextInput` now stays inside its box and scrolls sideways with the caret (`Home`/`End`, arrows, selection cut at the box edge, IME candidates follow the scroll).
- **New Tab (Mac too):** the default New Tab no longer shows the `+ Add shortcut` tile at rest (only with Customize open); the wallpaper file panel's button reads "Choose"; tile labels get a dark pill over a custom photo; a picture over 8,192 px a side is refused.

Unchanged on the Mac: `OsCopy::MAC` strings (`"Press Return…"`, pinned by a test), `Chrome::Mac`, `PreviewChrome::Mac` widths `[120., 104., 104.]`. Mac gates: `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo xtask verify`. Files:

- `apps/emblem/src/ui/{field_text.rs,text_input.rs,field.rs}`: clips overflowing single-line text, selection, and caret strictly to bounds (`.overflow_hidden()` + `ContentMask { bounds }` across `TextInput` and both `FieldStyle::{Pill, Bar}`) and scrolls horizontally (`scroll_offset` + `clip_selection_span` + scroll-aware `bounds_for_range`/`character_index_for_point`).
- `apps/emblem/src/ui/pages/welcome.rs`: `PreviewChrome::top_tab_widths` (`[120., 104., 104.]` on Mac vs `[112., 96., 96.]` on Windows).
- `apps/emblem/src/ui/pages/{newtab.rs,newtab_canvas.rs}`: `shows_add_tile` hides `+ Add shortcut` while Customize drawer is closed; zero-unsafe `MAX_WALLPAPER_DIM = 8_192` PNG/JPEG/WebP header check (`WallpaperError::DimensionsTooLarge`); dark legibility pill behind shortcut labels over wallpapers; `"Choose"` file picker label; `hint_for` wired via `os_copy`; search card clips overflowing input text cleanly.
- `apps/emblem/src/ui/os_copy.rs`: adds `newtab_hint` (`"Press Return to search or open an address"` on Mac, `"Press Enter to search or open an address"` on Windows).
- `apps/emblem/src/ui/{win_menu.rs,window.rs}`: Windows Emblem menu tab actions (`TogglePin`, `RenameTab`, Duplicate Tab, Close Other Tabs, Copy Clean Link, Copy as Markdown Link, Move Tab to `<Space>`); Windows UI module edits checked under shared `apps/` compile/test gates.
- `docs/emblem/{parity-mac-windows.md,windows-qa-2026-12-03.md}` and `log/devlog/2026-12-03-p7-polish-and-parity-gaps.md`: updated `D-20`/`G-06`–`G-13` parity status, `#55` QA findings (`PASS` / `BLOCKED` / Not Covered), and devlog.

Previous shared-code PRs (#58, #59, #60, #62, #66, #67) are merged on `main` (`22c89e2`).

## Proposed gate changes (for the Mac controller, after the owner's OK — issue #20 / W0-G)

None of these gate files were edited on `win/w0-cfg`. Exact proposed changes once ADR-007 is accepted:

### 1. `xtask/Cargo.toml`
Move `emblem-sys-mac.workspace = true` into `[target.'cfg(target_os = "macos")'.dependencies]`:

```diff
--- a/xtask/Cargo.toml
+++ b/xtask/Cargo.toml
@@ -16,7 +16,6 @@ emblem-engine.workspace = true
 emblem-blueprint.workspace = true
 # `cargo xtask bench`: process memory and CPU (sys-mac `proc`), the world's profile folder and
 # socket and the seeded session (store), world names (primitives).
-emblem-sys-mac.workspace = true
 emblem-store = { workspace = true, features = ["bench-seed"] }
 emblem-primitives.workspace = true
 serde.workspace = true
@@ -29,6 +28,9 @@ sha1_smol.workspace = true
 image.workspace = true
 toml = { version = "1", default-features = false, features = ["parse", "display", "serde"] }
 
+[target.'cfg(target_os = "macos")'.dependencies]
+emblem-sys-mac.workspace = true
+
 [dev-dependencies]
 # Params types of the gate's own test commands.
 schemars.workspace = true
```

### 2. `xtask/src/main.rs`
Gate `bench`, `bundle`, `icon`, `sign_setup` modules and dispatch arms on `#[cfg(target_os = "macos")]`; on other OSes print a message and exit 2:

```diff
--- a/xtask/src/main.rs
+++ b/xtask/src/main.rs
@@ -27,15 +27,19 @@
 use std::path::{Path, PathBuf};
 use std::process::{Command, ExitCode};
 
+#[cfg(target_os = "macos")]
 mod bench;
+#[cfg(target_os = "macos")]
 mod bundle;
 mod commands_complete;
+#[cfg(target_os = "macos")]
 mod icon;
 mod layers;
 mod lex;
 mod never_abort;
 mod purity;
+#[cfg(target_os = "macos")]
 mod sign_setup;
 #[cfg(test)]
 mod testdir;
@@ -348,13 +352,22 @@ fn main() -> ExitCode {
             ExitCode::SUCCESS
         }
         Some("verify") => run_verify(&repo_root(), args.get(1..).unwrap_or_default()),
+        #[cfg(target_os = "macos")]
         Some("bench") => bench::run(&repo_root(), args.get(1..).unwrap_or_default()),
+        #[cfg(target_os = "macos")]
         Some("bundle") => bundle::run(&repo_root(), args.get(1..).unwrap_or_default()),
+        #[cfg(target_os = "macos")]
         Some("sign-setup") => {
             sign_setup::run();
             ExitCode::SUCCESS
         }
+        #[cfg(target_os = "macos")]
         Some("icon") => icon::run(&repo_root(), args.get(1..).unwrap_or_default()),
+        #[cfg(not(target_os = "macos"))]
+        Some(cmd @ ("bench" | "bundle" | "sign-setup" | "icon")) => {
+            eprintln!("cargo xtask {cmd}: macOS only for now (P7 adds the Windows variant in W2/W6)");
+            ExitCode::from(2)
+        }
         Some(other) => {
             eprintln!("xtask: unknown command `{other}`\n\n{USAGE}");
             ExitCode::from(2)
```

### 3. `xtask/src/verify.rs`
Exclude the two macOS-only crates from `test_args()` on Windows (and mirror in `tests_gate_runs_the_whole_workspace`):

```diff
--- a/xtask/src/verify.rs
+++ b/xtask/src/verify.rs
@@ -54,7 +54,20 @@ pub fn selected(gate: &str, opts: &Options) -> bool {
 /// `cargo test` arguments of the `tests` gate: the whole workspace, nothing excluded. (The P0
 /// spike is outside the workspace, so there is nothing to exclude.)
 pub fn test_args() -> Vec<&'static str> {
-    vec!["test", "--workspace", "--locked"]
+    #[cfg(windows)]
+    {
+        vec![
+            "test",
+            "--workspace",
+            "--exclude",
+            "emblem-sys-mac",
+            "--exclude",
+            "emblem-web-wk",
+            "--locked",
+        ]
+    }
+    #[cfg(not(windows))]
+    {
+        vec!["test", "--workspace", "--locked"]
+    }
 }
```
Update `tests_gate_runs_the_whole_workspace` to expect `--exclude emblem-sys-mac --exclude emblem-web-wk` on `#[cfg(windows)]` and zero `--exclude` flags on `#[cfg(not(windows))]`.

### 4. `xtask/src/layers.rs`
Register the two Windows L5 crates and restrict `windows*` / `webview2-com*`:

```diff
--- a/xtask/src/layers.rs
+++ b/xtask/src/layers.rs
@@ -44,6 +44,8 @@ pub const TABLE: &[(&str, Class)] = &[
     ("emblem-engine", Class::Layer(4)),
     ("emblem-sys-mac", Class::Layer(5)),
     ("emblem-web-wk", Class::Layer(5)),
+    ("emblem-sys-win", Class::Layer(5)),
+    ("emblem-web-wv2", Class::Layer(5)),
     ("emblem-net", Class::Layer(5)),
     ("emblem-testkit", Class::Testkit),
     ("emblem", Class::Binary),
@@ -71,14 +73,24 @@ pub const RESTRICTED: &[(&str, &[&str], &str)] = &[
     ),
     (
         "gpui",
-        &["emblem", "emblem-sys-mac"],
-        "gpui draws the window: only apps/emblem and emblem-sys-mac use it. Expose a trait from emblem-engine instead.",
+        &["emblem", "emblem-sys-mac", "emblem-sys-win"],
+        "gpui draws the window: only apps/emblem, emblem-sys-mac and emblem-sys-win use it. Expose a trait from emblem-engine instead.",
     ),
     (
         "objc2*",
         &["emblem-sys-mac", "emblem-web-wk"],
         "the Objective-C bindings are unsafe territory: only the two unsafe crates use them (ADR-002, R8).",
     ),
+    (
+        "windows*",
+        &["emblem-sys-win", "emblem-web-wv2"],
+        "the Windows bindings are unsafe territory: only the two Windows platform crates use them (ADR-007, R8).",
+    ),
+    (
+        "webview2-com*",
+        &["emblem-sys-win", "emblem-web-wv2"],
+        "the WebView2 COM bindings are unsafe territory: only the Windows platform crates use them (ADR-007, R8).",
+    ),
     ("reqwest", &["emblem-net"], NET_ONLY),
     ("hyper", &["emblem-net"], NET_ONLY),
     ("hyper-util", &["emblem-net"], NET_ONLY),
@@ -93,6 +105,8 @@ pub const RESTRICTED: &[(&str, &[&str], &str)] = &[
             "emblem-engine",
             "emblem-sys-mac",
             "emblem-web-wk",
+            "emblem-sys-win",
+            "emblem-web-wv2",
             "emblem-net",
             "emblem-testkit",
             "emblem",
@@ -107,6 +121,8 @@ pub const RESTRICTED: &[(&str, &[&str], &str)] = &[
             "emblem-engine",
             "emblem-sys-mac",
             "emblem-web-wk",
+            "emblem-sys-win",
+            "emblem-web-wv2",
             "emblem-net",
             "emblem-testkit",
             "emblem",
@@ -117,8 +133,8 @@ pub const RESTRICTED: &[(&str, &[&str], &str)] = &[
     ),
     (
         "gpui-*",
-        &["emblem", "emblem-sys-mac"],
-        "GPUI's own crates draw the window like gpui: only apps/emblem and emblem-sys-mac use them. Expose a trait from emblem-engine instead.",
+        &["emblem", "emblem-sys-mac", "emblem-sys-win"],
+        "GPUI's own crates draw the window like gpui: only apps/emblem, emblem-sys-mac and emblem-sys-win use them. Expose a trait from emblem-engine instead.",
     ),
 ];
```
Update `layers::tests` (`table_has_the_crates_of_adr_001` and add a test for `windows*` / `webview2-com*` restrictions and `emblem-sys-win` / `emblem-web-wv2` L5 sibling checks).

### 5. `xtask/src/purity.rs`
Forbid `windows*` and `webview2*` in L0–L2:

```diff
--- a/xtask/src/purity.rs
+++ b/xtask/src/purity.rs
@@ -64,6 +64,14 @@ const FORBIDDEN_CRATES: &[(&str, &str)] = &[
         "objc2*",
         "L0-L2 know no OS: only the two unsafe crates use objc2",
     ),
+    (
+        "windows*",
+        "L0-L2 know no OS: only the Windows platform crates use windows*",
+    ),
+    (
+        "webview2*",
+        "L0-L2 know no OS: only emblem-web-wv2 uses webview2*",
+    ),
 ];
```
Add `windows::Win32::...` and `webview2_com::...` assertions to `forbidden_crates_are_flagged_at_the_path_root`.

### 6. `xtask/src/unsafe_gate.rs` and root `Cargo.toml`
- `xtask/src/unsafe_gate.rs`:
  - Add `("emblem-sys-win", "child HWND hosting, overlays, memory pressure, process stats, script pipe, Credential Manager, Windows Hello, updater system half")` and `("emblem-web-wv2", "WebView2 WebEngine, rule filters, user scripts")` to `UNSAFE_ALLOWED`.
  - Add `("emblem-sys-win", "trampoline")` and `("emblem-web-wv2", "wv")` to `GUARDS`.
  - Note: `xtask/src/main.rs::gate_unsafe` already skips `UNSAFE_ALLOWED` rows whose crate is not yet in the workspace (`let Some(c) = ... else { continue; };`), so registering all four crates before W1 works cleanly; once `emblem-sys-win` and `emblem-web-wv2` exist, `gate_unsafe` automatically verifies all four lint tables against the root.
  - Update `LintDrift` / `NoWorkspaceLints` fix messages to name the four unsafe crates (ADR-002, ADR-007) and update `allow_list_rows_have_reasons_and_guards` + `unsafe_lint_tables_agree` tests for the four-crate list.
- Root `Cargo.toml` lines 113–114 comment:
  Update "emblem-sys-mac and emblem-web-wk (ADR-002) repeat this table ... Keep the three in step." to include `emblem-sys-win` and `emblem-web-wv2` (ADR-007): "Keep the five in step."

### 7. `.github/workflows/ci.yml` and `scripts/ci-local.ps1`
- `.github/workflows/ci.yml`: add a `check-windows` job (`runs-on: windows-latest`) running pinned Rust `1.99.0` (`rustfmt`, `clippy`), `cargo-deny@0.20.2`, `cargo fmt --all --check`, `cargo clippy --workspace --exclude emblem-sys-mac --exclude emblem-web-wk --all-targets --locked -- -D warnings`, `cargo xtask verify`, and `cargo deny check licenses bans`; add `check-windows` to `ci-ok`'s `needs: [check, check-windows]` and verify both succeeded.
- `scripts/ci-local.ps1`: PowerShell twin of `scripts/ci-local.sh` running `cargo fmt --all --check`, `cargo clippy --workspace --exclude emblem-sys-mac --exclude emblem-web-wk --all-targets --locked -- -D warnings`, `cargo xtask verify`, and `cargo deny check licenses bans` (checking `cargo deny --version` upfront and exiting non-zero on any failure).

## Owner items

1. **Interactive visual check for W1 (#21):** run `cargo run -p emblem -- --world t1` on Windows and verify navigation, Back/Forward/Reload, `Ctrl+L` while a page has focus, suggestions overlay above the WebView2 page, resize + 100%/150% DPI move, and custom Windows caption buttons.
2. **ADR-007 status flip:** owner gave green light on 2026-11-27 (`docs/decisions/ADR-007-windows-platform.md` status flip to Accepted is owned by the owner / Mac controller since `docs/decisions/**` is a gate path).
3. ~~**W0-G (#20)** and **W1 dependencies (`webview2-com`, `windows` `0.62`)**:~~ approved and landed on 2026-11-27.

## API the app now needs from `emblem-sys-win` / `emblem-web-wv2`

*(Mac controller adds rows when a Mac phase adds a call; P4 is already merged on `main` at `9d55f74`, so the W1 facade commit b7 will match the current `apps/emblem` surface including P4 vault hooks.)*

**Built and run on the Mac 2026-12-28, not yet on Windows (Mac agent, `feat/space-shortcuts`):** with Spaces on, the New Tab page's pinned shortcuts and the sites dismissed with × are the current Space's.
- Shared code only, no OS branch: `Space::new_tab` and `BrowserState::new_tab` in `emblem-domain`, `window.setNewTab` in `emblem-engine`, `ui/pages/newtab.rs`. The stored list of spaces has a new optional field; an old one loads as before.
- **Please check on Windows:** after the update every Space shows the shortcuts you had. Pin one in a second Space, change Space with a blank tab on screen, and restart: each Space keeps its own.

## Incoming changes

*(The Mac controller writes here.)*

- 2026-11-27, Mac controller, **W0-G (#20) is written** (owner said ok; branch `w0g`, PR to follow): your seven proposals applied as written, plus one fix: `xtask/src/testdir.rs` is now `#[cfg(test)]` + `#[cfg(target_os = "macos")]` because only the macOS-only modules' tests use it (otherwise `dead_code` fails clippy `-D warnings` on Windows). Rows for `emblem-sys-win` and `emblem-web-wv2` are in `layers`, `purity` and `unsafe` (they apply when W1 creates the crates). `.github/workflows/ci.yml` has a `check-windows` job and `ci-ok` needs both jobs; `scripts/ci-local.ps1` added. Mac: fmt, clippy, `cargo xtask verify` ok, xtask tests 160 (155 + 5 new; 4 mutations of the new rows are caught); xtask also compiles and passes clippy `-D warnings` for `x86_64-pc-windows-gnu`. **Your job after the merge: run `pwsh scripts/ci-local.ps1` on the PC and put the result in this file;** a failing gate or an `xtask` test (a `/` path in a test, say) is a finding for the Mac controller to fix (gate files). ADR-007 is still Proposed (the owner decides).
- 2026-11-27, Mac controller: W0-S (`win/w0-cfg`, PR #32) verified on the Mac: `cargo fmt --check` ok, `cargo xtask verify` ok (128 commands), tests 2,975 passed / 0 failed / 149 ignored against 2,974 / 0 / 149 on `main` (+1 = your new `page_tools` test; nothing lost). ONE FIX needed on the Mac and made by the controller (commit `fe0fef1`): `clippy --workspace --all-targets -- -D warnings` failed with 10 `unwrap_used` errors in `emblem-bench`'s tests, because clippy's allow-unwrap-in-tests applies only to a module whose attribute is exactly `#[cfg(test)]`, not to `#[cfg(all(test, unix))]`. It is now `#[cfg(test)]` and `#[cfg(unix)]` on two lines (same meaning; also in `emblem-mcp` `fakes` and `apps/emblem` `profile_tests`, `update_flow_tests`). Rule for next time: never write `cfg(all(test, ...))` on a module; use two attributes. Please pull it and re-run your Windows clippy to confirm nothing changed there. Docs refreshed in `main` after `9d55f74`: `docs/emblem/windows-handoff.md` (new section 0 "State of main", sections 3.3 and 6 corrected: GitHub is the way to get and send code, do not enable the repo's pre-push hook on Windows), `CONTRIBUTING-WINDOWS.md`, the plan's Base note. Merge `main` into your branch to get them.
- `main` = `9d55f74` has P4 passwords: 64 `Effect` variants (was 50), 32 `WebEvent` variants, 128 commands, the vault ports `VaultStore`, `Authenticator`, `SecretBoard` in `crates/emblem-engine/src/ports.rs`, `Capabilities::{sign_in_forms, passkeys}`. The updater follows GitHub Releases' redirect to its CDN (ADR-008, Proposed). P5b (split view, several windows) and P6x (extensions) are paused: no new `Effect` variants are coming soon.
- 2026-12-02, Mac controller, **the Mac/Windows baseline** (the owner asked for it after seeing that the two windows differ): `docs/emblem/parity-mac-windows.md` now has the rules and a registry of every difference between the platforms (`D-xx` by design, `G-xx` a gap, `B-xx` a bug or a stale text), found by reading both sides. `cargo xtask verify` has a new `parity` gate (runs in your Windows job too): every file of the shared code with a `cfg(windows)`, `cfg!(windows)`, `cfg(unix)` or `cfg(target_os = ..)` has a row in `docs/emblem/parity-sites.txt` with its count and the registry ids that explain it. **For your open work (#55, #54):** if a PR adds or removes such a branch in shared code, the gate names the row to change; put the new difference in the registry in the same PR. The PR template (`.github/pull_request_template.md`) has a "Platforms" part: say what the Mac does for the same thing. The registry lists work that is yours to look at when you have room: B-01 (Mac glyphs such as ⌘S in texts shown on Windows), B-02 (Ctrl+F5 and Ctrl+Alt+R call an unsupported path), B-03 (controls that do nothing on Windows), G-06 (the Ctrl+Tab switcher ends at once), G-08 (a sleeping tab keeps only its address), G-09 (background tabs and the page menu), B-06 (stale texts: the release-notes template says downloads and Print are not included). Nothing in it is a verdict on the Windows work: most of it was planned for later and says so.
- 2026-12-03, Windows agent (response to PR #62 / #66 at `51f006b`): verified `51f006b` (parity rules, `parity` gate, and Bookmarks `CAN_PICK_FILE`) cleanly on real Windows 11, and landed `win/parity-fixes-b1-b7` closing all seven `B-01`..`B-07` rows + `G-13` capability gating (`reader_missing`, `content_rules_missing`, Settings dimming, `os_copy.rs` `D-20`, CDP `ReloadFromOrigin`, `WINDOWS_EXTRAS` + keymap-derived menu hints, `layout::Chrome::{Mac, Windows}`, atomic `write_screenshot`, 1,000-char title clip, R4 Find fallback index in Rust, `activate_pid` `emblem.exe` verification, `D-11`/`D-13` docs). `scripts/ci-local.ps1` ok (**2,786 passed, 0 failed, 22 ignored**, `parity ok: 260 OS branches in 33 files, 40 registry entries`); live WebView2 suite **20 passed, 0 failed, 208 checks**.
- 2026-12-03, Windows agent (on top of PR #67 at `22c89e2`, branch `win/polish-and-parity-gaps`): resolved `#42` New Tab / Welcome follow-ups, closed `G-06`, `G-11`, and `G-13`, advanced `G-07`, `G-08` (sleeping tab scroll capture/restore via deferred controller retire + isolated CDP), and `G-09` (`Ctrl`/middle-click background opens + `ContextMenuRequested` + URL-scoped download trust), ran scripted/visual `#55` QA on `target\release\emblem.exe --world qa-win` (caught & fixed `D-20` `newtab_hint`; interactive `SendInput` checks blocked by sandbox desktop isolation), and fixed long-URL horizontal overflow/scrolling across `TextInput` and `Field` (`Pill` + `Bar`). `scripts/ci-local.ps1` ok (**2,805 passed, 0 failed, 24 ignored across 53 suites**, `parity ok: 260 OS branches in 33 files, 40 registry entries`); live WebView2 suite **22 passed, 0 failed, 228 checks**.
- 2026-12-03, Mac controller, **PR #67 is merged** (`22c89e2`) after a Mac verify (details in the comment on #67 and in "Needs Mac verify" above), and #65 has B-01..B-07 checked (G-13 stays open: `session_state` and `snapshot` are still read by nothing). Nothing in it changes Windows. Two Mac-visible behaviours of #67 were kept on purpose and are worth knowing: `emblem://hidden` says "not available on this version of macOS" when the engine has no host style sheets, and Settings dims the Web Inspector row on a Mac whose WebKit has no inspector.
- 2026-12-03/05, Mac controller, **Mac top row and foot now match yours** (the owner's screenshots; PR #69, on top of #68): the Mac's sidebar top row is now your button too, `[Peel] <Emblem or the Space> ⌄` after the lights, and it opens **your App Menu** (the owner asked for that, not a Spaces menu). Shared code touched, please check on Windows that nothing moved: `ui/win_menu.rs` (`rows_for_chrome(state, Chrome)`; `rows_for` calls it with `Chrome::current()`; a `Hints` pair of keymap and writer, `format_mac_accel` is new; **your rows and your `Ctrl+…` hints are unchanged**, the Windows tests call `rows_for_chrome(.., Chrome::Windows)`), `ui/sidebar.rs` (`header_button` is the look `win_menu::header_button` calls; `top_row_metrics(chrome, room)`; `Frame.chrome`; it now shrinks and truncates, `min_w(0)`, which only shows with a very long name), `ui/window.rs` (`toggle_win_menu` lost its `if !cfg!(windows) { return; }`, so it opens on the Mac too; the sidebar header is one `parts.header = Some(match Chrome::current() ..)` and your arm is your code unchanged; `window.rs` 4 in `parity-sites.txt`), `ui/foot.rs` (`FootModel::bar_layout(width)` always has the gear: `D-05` retired, the `foot.rs` row is gone), `ui/peek_panel.rs`. The compact Peel button in the toolbar (sidebar folded, tabs on top) stays Windows-only. The Welcome Screen 2 preview (`ui/pages/welcome.rs`, `mock_window_with`) draws the same header button and foot as the real window: on the Mac the Peel mark, a name bar and a chevron after the lights, on both OSes the Downloads and Settings icons in the foot. **Windows preview changes:** a chevron after the name bar and the two foot icons; please look at Screen 2 once on Windows.
- 2026-12-05, Mac controller, **a two-finger swipe sideways on the sidebar changes the Space** (the owner's idea; on the Mac a trackpad, with the `spaces` flag on): shared code in `ui/sidebar.rs` (`Swipe`, a pure type with a test, and one `.on_scroll(guard_hook(..))` on the sidebar's root; `tab_row.rs` has `.on_scroll(` in its hook-guard test). It acts once per swipe (60 pt sideways, more sideways than vertical, momentum ignored), so the tab list still scrolls; it is the sidebar's only, the page keeps its own back/forward swipe. Content moving right = the Space before, moving left = the one after; a mouse's horizontal wheel counts too (two notches). **Please try it on Windows:** it should work with a precision touchpad's two-finger sideways pan (and a tilt wheel) if GPUI hands them over as `ScrollEvent`; the Mac side was checked with synthetic scroll events in a throwaway world, not with a real trackpad. A click-and-drag on the sidebar was not built (it would fight tab drags).
- 2026-12-07, Mac controller (`mac/space-animation`, stacked on #69): the sidebar moves between Spaces (setting `space_motion`: none, slide, fade, follow; Slide by default; off with the system's Reduce Motion). Shared files: `emblem-blueprint` settings, `emblem-engine` settings tests, `ui/space_motion.rs` (new, no OS code), `ui/sidebar.rs`, `ui/window.rs`, `ui/win_menu.rs` (`header_button` takes the name swap), `ui/theme.rs`, `ui/pages/welcome.rs` (screen 2 has a "Moving between Spaces" row of chips with Spaces on). No `cfg` branch added. **Yours to test on Windows when it lands:** the Settings picker; the Welcome chips; Alt+1..9 and Ctrl+Alt+Left/Right with Slide and Fade (the old list goes out and the new comes in, the name in the top button swaps, the colours blend); Follow with a precision touchpad two-finger sideways pan on the sidebar (if GPUI on Windows never sends the fingers-lifted phase the list lets go after 900 ms: say if it feels wrong). Details: `log/devlog/2026-12-07-space-motion.md`.
- 2026-12-07, Mac controller (`fix/page-arrow-keys`): on the Mac, with the Thai layout selected, the plain arrow keys, Home and End typed control characters (boxes) into a page's text field, in every release; fixed in `emblem-sys-mac::key_guard` (Mac only, no shared file touched, no parity row). **Yours to look at when you have room:** with a non-US keyboard layout selected (Thai, say), press Left, Right, Home and End in a text field of a page (`journal.localhost` fixture or any site) and say whether the caret moves; WebView2 takes its keys from Windows itself, so it should, but nobody has looked. Details: `log/devlog/2026-12-07-page-arrow-keys.md`.
- 2026-12-14, `emblem-mcp` v2 builder (`mcp2/0b`, ADR-009): added `EngineKind` and 7 `agent_*` capability flags to `emblem_engine::ports::Capabilities` (filled explicitly in both `emblem-web-wk` and `emblem-web-wv2::capabilities_for`), threaded `Capabilities` into `Ctx`, added the 7 `Surfaces::SCRIPT`-only `agent.*` commands (`agent.capabilities` live + 6 Phase 1 skeletons answering `Unavailable: not built yet`, registry count 129 -> 136), added the `capabilities` MCP tool in `apps/emblem-mcp`, and added parity rows `D-21` and `G-14` in `docs/emblem/parity-mac-windows.md`. No new `cfg` branch in shared code (`parity` gate unchanged at 257 sites / 32 files, now 42 registry entries). **Windows check:** verify `cargo xtask verify` and `emblem-web-wv2` compilation on Windows CI (`capabilities_for` uses a full struct literal with `EngineKind::WebView2` and all `agent_*` flags `false` until Slice 1g). Details: `log/devlog/2026-12-14-mcp2-0b.md`.
- 2026-12-14, `emblem-mcp` v2 builder (`mcp2/1a`, ADR-009): implemented `agent.snapshot` in `emblem-engine` (ported Playwright Apache-2.0 ARIA role/name & snapshot JS in `crates/emblem-engine/src/cmds/agent_snapshot.js`, Playwright notice in `THIRD_PARTY_NOTICES.md`, typed `AgentSnapshotOutput`, `Wait::AgentSnapshot`, `emblem_testkit::agent_fixtures`) and turned `agent_snapshot: true` on WebKit (`emblem-web-wk`) with a live `wk.rs` test. Windows `emblem-web-wv2` stays `agent_snapshot: false` until Slice 1g (`G-14` updated). No new `cfg` branch in shared code. Details: `log/devlog/2026-12-14-mcp2-1a.md`.
- 2026-12-14, `emblem-mcp` v2 builder (`mcp2/1b`, ADR-009): added `Effect::AgentSnapshot`, host-side `since` snapshot diffs (`agent_diff.rs` + per-tab ring cache in `Engine`), and `WKFrameInfo` multi-frame tracking (`emblem-web-wk/src/agent_frames.rs`, `agent_frames: world.is_test()`) with same-origin & cross-origin iframe live WebKit tests. `emblem-web-wv2` handles `Effect::AgentSnapshot` with an error until Slice 1g (`G-14` updated). No new `cfg` branch in shared code. Details: `log/devlog/2026-12-14-mcp2-1b.md`.
- 2026-12-14, `emblem-mcp` v2 builder (`mcp2/1c`, ADR-009): implemented `agent.act` (click, dblclick, hover, fill, select, check, press, scroll, focus) on WebKit via isolated-world JS (`agent_act.js`, `is_trusted: false`, `agent_js_input: world.is_test()`), returning a one-line summary + post-action diff against the tab's cached snapshot, and added `cc-number`/`cc-csc`/`cc-exp*` payment field masking (`"•••"`) in both `agent_snapshot.js` and `agent_act.js`. `emblem-web-wv2` handles `Effect::AgentAct` with an error until Slice 1g (`G-14` updated). No new `cfg` branch in shared code. Details: `log/devlog/2026-12-14-mcp2-1c.md`.
- 2026-12-15, `emblem-mcp` v2 builder (`mcp2/1d`, ADR-009): completed the Mac trusted-input spike (`agent_trusted_input_offscreen_spike`) proving AppKit `NSEvent`s deliver `event.isTrusted === true` to `WKWebView` across visible, hidden (`setHidden(true)`), detached (`window == None`), and offscreen-window tabs without selecting the person's tab; implemented native trusted `click`/`dblclick`/`hover`/`press` in `emblem-web-wk/src/agent_input.rs` (`agent_trusted_input: world.is_test()`, JS fallback for `fill`/`select`/`check`/`scroll`/`focus`/iframes). Windows `emblem-web-wv2` stays `agent_trusted_input: false` until Slice 1g (`D-21` and `G-14` updated). No new `cfg` branch in shared code. Details: `log/devlog/2026-12-15-mcp2-1d.md`.
- 2026-12-15, `emblem-mcp` v2 builder (`mcp2/1e`, ADR-009): implemented `agent.fillForm`, `agent.waitFor` (`load|text|ref_visible|ref_gone|network_idle`), `agent.handleDialog` (`alert|confirm|prompt`), and `agent.findRefs` on WebKit + engine, added explicit input caps (`value <= 16 KiB`, `keys <= 64 chars`, `fields <= 100`), added isolated-world `elementFromPoint` obscured-target detection (`"obscured: ..."`) before native clicks, and recorded the 1d spike outcome in ADR-009 Decision 5. `emblem-web-wv2` handles `Effect::AgentFillForm`/`AgentWaitFor`/`AgentFindRefs` with an error until Slice 1g (`G-14` updated). No new `cfg` branch in shared code. Details: `log/devlog/2026-12-15-mcp2-1e.md`.
- 2026-12-15, `emblem-mcp` v2 builder (`mcp2/1f`, ADR-009): added host-drawn set-of-marks PNG rendering and element-ref cropping (`page.screenshot { marks, ref_id }`, `Effect::AgentScreenshot`) in pure Rust (`emblem-engine/src/cmds/agent_marks.rs` + read-only isolated-world `agent_marks.js`, never touching the DOM) and turned `agent_screenshot_marks: world.is_test()` on WebKit (`emblem-web-wk`) with a live pixel test (`agent_screenshot_host_marks_pixel_test`). Windows `emblem-web-wv2` handles `Effect::AgentScreenshot` with `ok: false` until Slice 1g (`G-14` updated). No new `cfg` branch in shared code. Details: `log/devlog/2026-12-15-mcp2-1f.md`.
- 2026-12-16, `emblem-mcp` v2 builder (`mcp2/1g`, ADR-009): implemented the WebView2 side of Phase 1 (`1a`–`1f`) in `crates/emblem-web-wv2/src/agent.rs` and `cdp.rs` (`Page.createIsolatedWorld` `"Emblem"`, `Page.getFrameTree` + OOPIF `Target.attachToTarget` + `ICoreWebView2_11::CallDevToolsProtocolMethodForSession`, CDP `Input.dispatchMouseEvent`/`Input.dispatchKeyEvent` trusted input with JS fallback, async `agent.waitFor`, `agent.fillForm`, `agent.findRefs`, and `CapturePreview` + shared Rust PNG marks/crop; all 5 Phase 1 flags set to `world.is_test()` in `capabilities_for`). **Windows live test check needed on a real Windows PC:** run `cargo test -p emblem-web-wv2 --test wv2 -- --ignored` (not runnable from macOS; Windows CI verifies compilation, clippy `-D warnings`, `xtask verify`, and unit tests). No new `cfg` branch in shared code (`G-14` updated). Details: `log/devlog/2026-12-16-mcp2-1g.md`.

- 2026-12-08, Mac controller (`fix/address-mouse-select`): the mouse now selects text in the address field and in Emblem's own text inputs (it never did: the only mouse handler focused the box). One click puts the caret under the pointer, ⇧-click extends, two clicks select the word, three the line, dragging selects (also past the ends of the box). Shared files: `ui/field_text.rs` (`press`, `drag_to`, `select_word_at`, no OS code), `ui/text_input.rs` (`byte_at_pointer`, `follow_drag`, `TextInput` press/drag), `ui/field.rs` (`Field` press/drag). No `cfg` branch added. **Yours to test on Windows when it lands:** in the address bar with `localhost:8090` typed, double-click `8090` (it selects `8090`), triple-click (the whole line), drag across a few letters, drag out of the box to the left and right, click inside and type (it inserts there); the same in a dialog input (the rename-space box). GPUI should deliver `click_count` and button-held moves on Windows as on the Mac; if a double click selects only one letter or a drag selects nothing, say so. `devlog 2026-12-08-address-mouse-select`.

- 2026-12-11, Mac controller (`feat/split-view`, Task 0 of `docs/plans/2026-12-11-emblem-split-view-plan.md`, #28): **split view's shared skeleton is in, behind the flag `split_view` (off by default).** With it off nothing changes. With it on, the six `split.*` commands answer `Unavailable` "split view is not built yet". Shared files: `emblem-blueprint` (`flags.rs`, `keymap.rs`: `pc_accel` maps `cmd-alt-n` to `ctrl-alt-n`, and `for_pc` never binds `ctrl-left`/`ctrl-right`), the domain (`tabs/split.rs`, `Strip.splits`, four `Split*` events, `SessionDoc.splits`/`SessionSpace.splits`, skipped when empty), the engine (`cmds/split.rs`, 135 commands), the app (`menu.rs`, `ui/win_menu.rs` seven rows after the current-tab rows, `ui/os_copy.rs` PC help, `ui/layout.rs` `Input.split`/`Plan.pages`). No `cfg` added; `parity-sites.txt` unchanged. **What Stream C and the Windows checklist need:** (1) Stream C owns `crates/emblem-sys-win/src/host_view.rs` only: `WM_PARENTNOTIFY` button-down hit-tests the click point against each visible page's `last_rect` (a pure `page_at`), and `place(surface)` must stop leaving element full screen because another surface was placed (`hide`/`remove`/`prune` of the full-screen surface still leave it). (2) Keys on Windows: Ctrl+Alt+N is Split Current Page; Ctrl+←/→ must keep moving by word in the address field and in web text fields with the flag on (`win_accel` test `split_view_takes_ctrl_alt_n_and_never_ctrl_arrows` covers the data). (3) The App Menu shows the split rows with `Ctrl+Alt+N` on Split Current Page and no hint on Focus Left/Right. (4) The checklist itself is section 3 of the plan's Verification; run it after Streams A, B and C merge.

- 2026-12-28, Mac controller (`feat/field-completes`): **Return goes to the site whose name you began to type**, in the address field and on the New Tab page. Shared code (`emblem-domain` `address/rank.rs`, `ui/field_text.rs`, `ui/field.rs`, `ui/text_input.rs`, `ui/pages/newtab.rs`), no OS code. **Yours to test on Windows:** visit a site, then type the start of its name in both places: the rest is filled in and selected, the first line is chosen, and Enter opens the home page. Backspace takes the filled-in part away and Enter then searches. With a Thai keyboard and with an IME that composes (Japanese or Chinese), nothing is filled in until the text is committed, and no letter is lost. `devlog 2026-12-28-return-goes-to-the-site`.
- 2026-12-28, Mac controller (`feat/several-windows`, `feat/several-windows-app`): **several windows** ([#29](https://github.com/KJ-AIML/emblem/issues/29), `G-18`), behind the setting, on the Mac. The state, the session and the commands are shared, and so is `ui/windows.rs`, which opens and closes GPUI windows until they equal the state's. **On Windows nothing changes:** `main.rs` sets `Windows::host` to `false`, the setting is dimmed, and a session with several windows opens as its longest-open one, with the others written back whole. **Yours, when you take it:** give each GPUI window its own WebView2 parent, look at the caption buttons and the taskbar with two windows, choose the key (`Ctrl+N` is free), then set `host` to `true` and run the hand list in `devlog 2026-12-28-several-windows-app`.

- 2026-12-31, Mac controller (`feat/agent-in-background`): **agents work around the person** (`log/devlog/2026-12-31-agents-work-around-the-person.md`, `G-20`). Shared: the tab an agent session works in stays awake, a session's calls wait while the person uses its tab, an agent's question does not take the keyboard from someone typing. To do on Windows: hear a key and every click of the person in a page (`HostView::on_key_down` calls nothing there, `on_page_click` only when the page gets the keyboard), without hearing the agent's own CDP input.
- 2026-12-31, Mac controller (`hotfix/file-upload`): **upload buttons did nothing on the Mac** (`log/devlog/2026-12-31-file-upload.md`): the Mac's web view needs the app to show the file window, and it never did. Mac only (`emblem-web-wk/src/files.rs`). WebView2 shows its own, so there should be nothing to do here. **Yours to test on Windows:** an upload button (one file, several files, Cancel) on a real site, and that an agent's click on one does not put a file window in front of the person: on the Mac it opens none.
