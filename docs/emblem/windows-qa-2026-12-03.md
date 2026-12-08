# Windows QA Pass — 2026-12-03 (`#55`)

- **Branch:** `win/polish-and-parity-gaps`
- **Target binary:** `target\release\emblem.exe --world qa-win` (R9 isolated world; never `%LOCALAPPDATA%\Emblem`)
- **Host environment:** Windows 11 x64 (`dpi = 96`, WebView2 Evergreen Runtime, single display)
- **Constraint encountered (important):** This shell executes on an isolated sandbox desktop (`ThreadDesktop = exebox-...`) separate from the interactive `Default` desktop (`OpenInputDesktop = Default`, `GetForegroundWindow() = 0x0`). Win32 `SendInput` (`cbSize = 40`) returns `sent = 0` with `ERROR_ACCESS_DENIED (5)`, and GPUI (`Zed::Window`) exposes `uia_nodes = 7` without child UIA controls for sidebar buttons or the address bar. In keeping with environment integrity rules, no sandbox bypass was attempted.
  - Items drivable via process launch, loopback HTTP, Win32 `WM_COPYDATA` single-instance handoff, Win32 window-management APIs (`MoveWindow`, `ShowWindow`, `WM_CLOSE`), `PrintWindow` (`PW_RENDERFULLCONTENT`) visual inspection, and live WebView2 integration tests (`crates/emblem-web-wv2/tests/wv2.rs`) are reported as **PASS** / **FAIL** below.
  - Physical keyboard/mouse/IME desktop interactions are explicitly reported as **BLOCKED** or **Not covered** with an owner checklist at the end.

---

## 1. Release Binary Launch, Visual & Lifecycle Checks (`--world qa-win`)

| Check | How driven / observed | Result | Notes |
| --- | --- | --- | --- |
| Fresh world Welcome Screen 1 | Deleted `%LOCALAPPDATA%\Emblem (qa-win)`, launched `emblem.exe --world qa-win`, waited for `Zed::Window`, captured `PrintWindow` | **PASS** | `size=1216x808`, `dpi=96`, `exit=0` on `WM_CLOSE`. Screenshot shows `emblem://welcome`, `"Hello. This is Emblem. A small browser that sits lightly on your PC."`, `Skip`, `Next`, sidebar `Welcome`. |
| New Tab on second launch | Relaunched `emblem.exe --world qa-win`, captured `PrintWindow` | **PASS** (after fix) | Welcome skipped (`New Tab` shown); initially caught Mac copy `"Press Return..."` (fixed under `D-20`, see §3); screenshot after fix confirms `"Press Enter to search or open an address"`, zero `+ Add shortcut` tile at rest, `Customize` pill bottom-right. |
| Loopback HTTP navigation & child HWND bounds | Started .NET `HttpListener` on `127.0.0.1:<ephemeral>`, launched `emblem.exe --world qa-win http://127.0.0.1:<port>/`, inspected `EnumChildWindows` + `PrintWindow` | **PASS** | HTTP hits `/` and `/favicon.ico`; `EmblemWebView2Container` / `Chrome_WidgetWin_0` / `Chrome_WidgetWin_1` / `Chrome_RenderWidgetHostHWND` (`vis=True`, `992x756`); renders `"QA Home ทดสอบ (Emblem Windows)"` + sidebar title `QA Home ทดสอบ`. |
| Second-instance HTTP handoff | While running, launched `emblem.exe --world qa-win http://127.0.0.1:<port>/second` | **PASS** | Second process exited `0`; HTTP server logged `/second` + `/favicon.ico`; screenshot shows `"QA Second Page"` open in a new tab in the existing window. |
| Non-ASCII Thai HTML path with spaces (`WM_COPYDATA`) | Launched second instance with `...\ทดสอบ ไทย\ทดสอบ ไฟล์.html` | **PASS** | Second process exited `0`; UTF-8 Thai body and sidebar title `ทดสอบไฟล์ไทย` (`ท` monogram) rendered cleanly in active tab. |
| Dangerous scheme CLI refusal | Launched second instance with `javascript:alert(9)` | **PASS** | Second process exited `0`; running window remained alive (`main_alive=True`) on `ทดสอบไฟล์ไทย` with no script execution. |
| Narrow resize, Maximize, Minimize, Restore | `MoveWindow` to `520x360` logical (`outer 536x368`), `SW_MAXIMIZE`, `SW_MINIMIZE`, `SW_RESTORE` + `PrintWindow` | **PASS** | At `536x368`, active `EmblemWebView2Container` resizes to `318x316 vis=True`, background views remain `vis=False`, toolbar & Windows caption buttons do not overlap; `IsZoomed=True`, `IsIconic=True`, clean restore. |
| Clean `WM_CLOSE` & session restore | Sent `WM_CLOSE` (`exit=0`), relaunched `emblem.exe --world qa-win` with no URL args | **PASS** | Restored all 4 tabs (`New Tab`, `QA Home ทดสอบ`, `QA Second Page`, active `ทดสอบไฟล์ไทย`) cleanly (`exit=0` on close). |
| R9 real-profile isolation | Checked `%LOCALAPPDATA%\Emblem` before & after QA | **PASS** | Real profile `<absent> -> <absent>` (untouched); all QA state isolated in `%LOCALAPPDATA%\Emblem (qa-win)` (`emblem.redb`, `WebView2`). |

---

## 2. Live WebView2 Automated Runtime Suite (`crates/emblem-web-wv2/tests/wv2.rs`)

Live out-of-process Evergreen WebView2 runtime tests (`cargo test -p emblem-web-wv2 --test wv2 --locked -- --ignored`) cover engine/view behavior inside real Edge WebView2 processes, including two new runtime integration tests added in this PR (`icon_links_collector_returns_declared_icons_and_skips_private` for **G-11**, and `sleep_and_restore_preserves_scroll_position` for **G-08**).

- Initial post-implementation run before the `newtab_hint` doc/string polish: **22 passed, 0 failed (228 checks passed)**.
- Re-verification run after all final code & doc edits is recorded in the final gate log alongside `scripts\ci-local.ps1`.

---

## 3. Defects Found & Fixed During This QA Pass

1. **`D-20` Mac-only hint on Windows New Tab (`newtab_hint`):**
   - **Found in:** Initial `PrintWindow` screenshot inspection of `New Tab` (`emblem.exe --world qa-win`), which rendered `"Press Return to search or open an address"` instead of `"Press Enter..."`.
   - **Root cause:** `apps/emblem/src/ui/pages/newtab.rs` hardcoded `"Press Return to search or open an address"` rather than reading `os_copy`.
   - **Fix + regression test:** Added `newtab_hint: &'static str` to `apps/emblem/src/ui/os_copy.rs` (`"Press Return..."` on macOS, `"Press Enter..."` on Windows), wired `hint_for(private, pc)` in `apps/emblem/src/ui/pages/newtab.rs`, updated `the_hint_says_when_the_tab_is_private` to assert both platforms, and verified visually in `02_newtab_fixed_hint.png`.

2. **Long link/text horizontal overflow in `TextInput` & `Field` (`NewTabPage` search card & single-line inputs):**
   - **Found in:** Owner dogfooding screenshot (`New Tab` search card with a long Google Search URL extending out the right edge of the card to the window border).
   - **Root cause:** `TextInput::render` (`apps/emblem/src/ui/text_input.rs`) and `FieldStyle::Bar` (`apps/emblem/src/ui/field.rs`) did not wrap `InputLine` / `TextLine` in `.overflow_hidden()`, `InputLine::paint` / `TextLine::paint` did not mask to `bounds`, and neither scrolled horizontally (`scroll_x`) to keep the caret inside the visible box when a line exceeds box width.
   - **Fix + regression tests:** Added pure `scroll_offset` and `clip_selection_span` in `apps/emblem/src/ui/field_text.rs`, shared `prepaint_scrolled_decor`, `paint_scrolled_line` (masked with `ContentMask { bounds }`), and `scrolled_range_bounds` in `apps/emblem/src/ui/text_input.rs` across both `TextInput` and `Field`, updated `bounds_for_range` / `character_index_for_point` for `-scroll_x` / `+scroll_x`, added `.overflow_hidden()` in `TextInput`, `Field` (`Pill` and `Bar`), and `NewTabPage`'s search card (`apps/emblem/src/ui/pages/newtab.rs`), with unit + guard tests across all four files.

---

## 4. BLOCKED (Sandbox Desktop Input Isolation)

The following interactive items require OS-injected or physical input on the unlocked `Default` desktop and returned `ERROR_ACCESS_DENIED (5)` from `SendInput` inside `exebox`:

- **Keyboard shortcuts & switcher (`G-06`):** `Ctrl+L`, `Ctrl+T`, `Ctrl+W`, `Ctrl+Tab` hold-and-release (`WH_KEYBOARD_LL` + `WH_MOUSE_LL`), `Alt+Left/Right`, `Ctrl+F`, `Ctrl+=`/`-`/`0`, `F5` / `Ctrl+F5`.
- **Welcome Screens 2 & 3 interactive progression:** Clicking `Next`, verifying Welcome Screen 2 PC preview chrome (`[Peel] ... _ [] X` and `112/96/96` widths) and finishing setup.
- **New Tab Atelier Customize Drawer (`#42`):** Opening `Customize`, toggling tiles, picking local `.png`/`.jpg`/`.webp` wallpaper via Win32 file picker, adding/pinning/hiding shortcuts, checking dark pill legibility over bright/dark wallpapers.
- **Tab & Page Context Menus (`G-07`, `G-09`):** Right-click tab menu (`Pin Tab`, `Rename Tab`, `Duplicate Tab`, `Close Other Tabs`, `Copy Clean Link`, `Copy as Markdown Link`, `Move Tab to <Space>`) and right-click WebView2 page menu (`Open Link/Image/Video/Audio in New Tab`, `Save Linked/Image/Video/Audio File`, `Ctrl`-click / middle-click background tabs).
- **Interactive Sleeping Tab Sleep/Wake (`G-08`):** Scrolling a long page, letting it sleep (or forcing sleep), switching back, and confirming smooth visual scroll restoration with the user eyes.

---

## 5. Not Covered (Hardware / OS Coverage Outside Single Win11 Display)

- **Physical Thai IME candidate window positioning** inside the address bar and inside WebView2 `<input>` fields.
- **Multi-monitor & mixed DPI (`100%` <-> `150%`/`200%`) window dragging** (`WM_DPICHANGED`, WebView2 rasterization scale update, overlay coordinates).
- **Windows 10 22H2** host smoke check (only Windows 11 x64 tested here).
- **Signed SmartScreen flow & Windows Taskbar download progress visual check** (preview binaries are unsigned).

---

## 6. Owner Quick Checklist on Unlocked Windows Desktop

```powershell
# Isolated QA profile — never touches %LOCALAPPDATA%\Emblem
.\target\release\emblem.exe --world qa-win-manual
```

1. Step through Welcome Screens 1–3; verify `Screen 2` shows Peel + `_ [] X`.
2. Switch to Thai IME (`Win+Space`), type Thai in address bar (`Ctrl+L`) and on a search page, confirming candidate popup placement.
3. Press `Ctrl+Tab` (hold), verify switcher opens, click away or release `Ctrl` to confirm `G-06` hook teardown.
4. Right-click a tab (`G-07`) and a web link/image (`G-09`); `Ctrl`-click and middle-click a link to verify background tab creation.
5. Drag Emblem between monitors with different DPI scaling (`100%` / `150%`).
