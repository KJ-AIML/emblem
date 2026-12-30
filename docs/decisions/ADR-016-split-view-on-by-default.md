# ADR-016: split view graduates to on by default

- **Status:** **Accepted 2026-12-30 by the owner** ("เปิด Split view ตั้งแต่แรกในเวอร์ชันหน้าเลย").
- **Date:** 2026-12-30
- **Uses:** the rule of ADR-013. R6 is unchanged for every flag not named there or here.

## Context

Split view (#28) has been in the app since 0.1.5 behind `flags.split_view`, off. With it off there is no menu item, key or button, so nothing says that it exists: the owner looked for it in 0.1.14 and thought it was gone.

## Decision

`split_view` is on `GRADUATED`. New profiles have it on. A profile from before has it turned on **once**; after that the switch in Settings › Tabs is the person's, and off stays off.

## Consequences

- With one page on screen the window looks as it did. A second live page costs memory only while a pair is on screen.
- **Dragging a tab in the sidebar changes:** dropped on the middle of another tab it makes a pair. To move it, drop it near the top or bottom edge of a row, where the line shows. The release notes say so.
- `⌥⌘N` no longer reaches the page. `⌃←` and `⌃→` do not either, where macOS had not taken them for Mission Control.
- A pair that was saved while the flag was off shows as a pair again.
- **Windows gets the same default from shared code.** Before a Windows build with it is released, the keyboard rows of #102 must be checked on a PC. One is a real risk: `Ctrl+Alt+N` is what AltGr+N sends, which types a letter on some layouts (ń on Polish). If it does take the letter, that is fixed first.
