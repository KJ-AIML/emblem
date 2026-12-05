# 2026-12-03: Mac verify of PR #67 (the Windows parity fixes B-01..B-07) and one Mac fix it needed

The Windows agent's `win/parity-fixes-b1-b7` (PR #67, head `8780808`) changed shared code: the per-OS wording table, the layout plan, the Settings capability gating, the keymap-derived menu hints. The baseline (`docs/emblem/parity-mac-windows.md`, rule 3) asks the other platform to check it, so the Mac side did.

## What was checked
- `scripts/ci-local.sh` on a clean worktree of the head: fmt, clippy `-D warnings`, `cargo xtask verify` (parity ok: 260 OS branches in 33 files, 40 registry entries), `cargo deny`, notices: all green. 3,143 tests passed, 0 failed (`apps/emblem` 896/896; `rank_perf` passed locally, so the one red macOS CI step was only #64).
- The "Needs Mac verify" list in `docs/emblem/windows-status.md`, each item read against the code: `Keymap::default()` (blueprint is not in the diff), `OsCopy::MAC` (the old constants, pinned by assertions), `Chrome::Mac` (78×38, header 38, no right reserve; `bar_layout(w, false)` equals the old `layout(w)`), `WINDOWS_EXTRAS` (read only under `#[cfg(windows)]`), the Mac capabilities (no row dimmed on a normal Mac), the Welcome traffic lights (the old code). The registry and `parity-sites.txt` agree with the code and with the gate's counts.
- PR #67 was merged as `22c89e2`; #65 has B-01..B-07 checked (G-13 stays open: `session_state` and `snapshot` are read by nothing).

## What it found [decided-by-agent]
1. **Unintended Mac change, fixed in #68.** The Welcome Screen 2 preview with the tabs on top drew its three tabs 120, 104 and 104 pt wide; #67 made them 112, 96 and 96 on both OSes (the code did not branch on `PreviewChrome` for the widths). The Windows agent's #68 adds `PreviewChrome::top_tab_widths()`, which returns the Mac's old numbers for the Mac and #67's for Windows, with a test of both; the Mac side had written the same function, so this branch dropped its copy.
2. **Kept on purpose, Mac-visible only in a degraded case.** `emblem://hidden` says "Hiding parts of a page is not available on this version of macOS." when the engine has no host style sheets (`sheets_missing`), instead of offering ⇧⌘H, which would be refused. Settings dims the Web Inspector row ("Not available on this system") on a Mac whose WebKit has no inspector, instead of a switch that does nothing. A normal Mac sees neither. Same rule as Windows' G-13: a control that cannot work says so.

## The owner's two screenshots: the Mac's top row and foot were plainer than Windows' [decided-by-agent]
The owner put a Mac window next to a Windows one (arrows at the sidebar's top-left and at the foot): on the Mac the space's name was plain text, on Windows a button with the Peel mark, the name and a chevron; the foot had a Settings gear only on Windows. Registry `D-01` and `D-05` filed both under "Windows has no menu bar", but a button and a gear are not forced by the OS, so the Mac now has both:
- **Top row.** After the lights (or alone in full screen) the Mac shows `[Peel] <Emblem or the Space> ⌄`, the one look both OSes draw (`sidebar::header_button`, which `win_menu::header_button` now calls). It opens the App Menu, the same menu as Windows' (see "The button opens the App Menu" below); it first opened the Spaces menu and the owner changed that.
- **Foot.** The Settings gear sits beside Downloads on both OSes (`FootModel::bar_layout(width)` has no OS argument any more). `D-05` is retired; `foot.rs` has no OS branch left and `window.rs` one fewer, so `parity-sites.txt` drops a row and counts 258 branches in 32 files.
- `layout::Chrome` now travels in `sidebar::Frame` and `top_row_metrics(chrome, room)`, so the Mac's row numbers (38 pt, or 33 pt in full screen, and 14 pt under) no longer depend on whether the name is a button.

Checked by hand in a throwaway test world (real window, real clicks): the button, its menu with the current space ticked, the second press closing it, the gear opening Settings, a 30-character name. Screenshots in `/tmp/hdr-shots/` (not in the repo). Not done: the narrowest sidebar (180 pt) by dragging, full screen.

## Docs
`parity-mac-windows.md` header and B-table now say merged and Mac verified, and `D-01`/`D-05` are rewritten; `windows-status.md` records the verify and has an "Incoming changes" entry for the Windows agent.

## Still open
- Nothing from this verify. The Windows checks (live WebView2 suite, `ci-local.ps1`) are the Windows agent's, taken from the PR as reported; the Mac side did not rerun them.

## The Welcome preview follows the real window (2026-12-05) [decided-by-agent]
The owner asked for the same top-left button and foot in the Welcome page's example window. `mock_window_with` now draws, with the sidebar layout: after the Mac's lights the Peel mark, a name bar and a chevron (Spaces on only, as the real Mac window; `PreviewChrome::has_header_button`, tested for both OSes), and in the foot the Downloads and Settings icons before the Spaces' dots. Windows' preview gets the chevron and the same foot. Checked by hand on a Mac in a fresh throwaway world (Screen 2, Spaces off and on); not seen on Windows.

## The button opens the App Menu, as on Windows (2026-12-05) [owner's decision]
The first version of the Mac's top-row button opened the Spaces menu, the foot chevron's. The owner pointed out that this menu is already one press away in the foot, so the button should do what Windows' does: open the App Menu (New Tab, History, Settings, Zoom, layout toggles, Spaces & Profiles, Quit). What changed:
- `win_menu::rows_for_chrome(state, chrome)` builds the rows; the hints come from the keymap of the OS (`Keymap::for_pc()` with `Ctrl+Shift+N` on Windows, the Mac's own keymap with `⇧⌘N` through the new `format_mac_accel`). The rows are the same on both. A test pins that (`the_mac_app_menu_is_the_same_menu_with_the_mac_keymaps_hints`).
- `toggle_win_menu` no longer returns early off Windows; the Mac anchors the overlay at the button's bounds of the last frame (`header_bounds`). The Mac keeps its system menu bar as well.
- Removed what the Spaces-menu design had added to `foot.rs` (`Anchor::Header`, `open_space_menu`, `header_menu_open`) and `sidebar::header_name`. The gear in the foot stays.
- The Welcome preview shows the header button with Spaces on or off, as the real window does now (`PreviewChrome::has_header_button`).
- Checked by hand on a Mac in a fresh throwaway world: the button opens the menu under itself with Mac hints (⌘T, ⇧⌘N, ⌘, ⌘Q ...), a second press closes it, "Settings…" opens the Settings page. Not checked: full screen, a narrow sidebar, keyboard navigation inside the menu on the Mac, and anything on Windows.

## A two-finger swipe on the sidebar changes the Space (2026-12-05) [owner's idea]
The owner asked for it: two fingers on the trackpad, left or right, over the sidebar only (over the page the same swipe is the page's back and forward), and on Windows too. `sidebar::Swipe` takes the scroll events of the sidebar's root: it acts once per swipe after 60 points sideways when the move is more sideways than vertical (so the tab list still scrolls), and a swipe's momentum is the same swipe (a gap of 150 ms ends it). The content moving right is the Space before, moving left the Space after (what the system calls the direction, so it follows the user's natural-scrolling setting); a mouse's horizontal wheel works too, two notches. It needs the `spaces` flag, as the mouse side buttons do. Not built: a click-and-drag, which would fight the tab drags.
Checked on a Mac in a throwaway world with three Spaces and synthetic horizontal scroll events (a small tool posting pixel scrolls with begin/change/end phases): a swipe changes the Space once in either direction (the name in the top button and the tint follow), a 32-point swipe and a vertical scroll change nothing. Not checked: a real trackpad (its momentum events), the peek's panel, Windows.

