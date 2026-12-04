# 2026-12-03: Mac verify of PR #67 (the Windows parity fixes B-01..B-07) and one Mac fix it needed

The Windows agent's `win/parity-fixes-b1-b7` (PR #67, head `8780808`) changed shared code: the per-OS wording table, the layout plan, the Settings capability gating, the keymap-derived menu hints. The baseline (`docs/emblem/parity-mac-windows.md`, rule 3) asks the other platform to check it, so the Mac side did.

## What was checked
- `scripts/ci-local.sh` on a clean worktree of the head: fmt, clippy `-D warnings`, `cargo xtask verify` (parity ok: 260 OS branches in 33 files, 40 registry entries), `cargo deny`, notices: all green. 3,143 tests passed, 0 failed (`apps/emblem` 896/896; `rank_perf` passed locally, so the one red macOS CI step was only #64).
- The "Needs Mac verify" list in `docs/emblem/windows-status.md`, each item read against the code: `Keymap::default()` (blueprint is not in the diff), `OsCopy::MAC` (the old constants, pinned by assertions), `Chrome::Mac` (78×38, header 38, no right reserve; `bar_layout(w, false)` equals the old `layout(w)`), `WINDOWS_EXTRAS` (read only under `#[cfg(windows)]`), the Mac capabilities (no row dimmed on a normal Mac), the Welcome traffic lights (the old code). The registry and `parity-sites.txt` agree with the code and with the gate's counts.
- PR #67 was merged as `22c89e2`; #65 has B-01..B-07 checked (G-13 stays open: `session_state` and `snapshot` are read by nothing).

## What it found [decided-by-agent]
1. **Unintended Mac change, fixed here.** The Welcome Screen 2 preview with the tabs on top drew its three tabs 120, 104 and 104 pt wide; #67 made them 112, 96 and 96 on both OSes (the code did not branch on `PreviewChrome` for the widths). `PreviewChrome::top_tab_widths()` now returns the Mac's old numbers for the Mac and #67's for Windows, with a test of both.
2. **Kept on purpose, Mac-visible only in a degraded case.** `emblem://hidden` says "Hiding parts of a page is not available on this version of macOS." when the engine has no host style sheets (`sheets_missing`), instead of offering ⇧⌘H, which would be refused. Settings dims the Web Inspector row ("Not available on this system") on a Mac whose WebKit has no inspector, instead of a switch that does nothing. A normal Mac sees neither. Same rule as Windows' G-13: a control that cannot work says so.

## Docs
`parity-mac-windows.md` header and B-table now say merged and Mac verified; `windows-status.md` records the verify and has an "Incoming changes" entry for the Windows agent (check `top_tab_widths()` on Windows: its numbers did not change).

## Still open
- Nothing from this verify. The Windows checks (live WebView2 suite, `ci-local.ps1`) are the Windows agent's, taken from the PR as reported; the Mac side did not rerun them.
