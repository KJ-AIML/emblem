# 2026-12-28: an agent's navigate wakes a sleeping tab (#168)

## What was wrong
- `emblem-mcp`'s `navigate` on a sleeping tab answered "is loading the new page", but nothing loaded: the engine kept the address for the next wake. Every page tool then answered `unavailable`, and in an agent session nothing ever wakes that tab.
- The same for a tab restored from the last session that never loaded, and for a crashed one off screen.

## What landed
- **A script's `tab.navigate` loads the page now**, whatever state the tab is in (`loads_now` in `cmds/tab.rs`). The view is made in the background; the person's selection does not move. A sleeping tab forgets the page it kept first, so the old page never loads.
- **The window is as before:** an address given to a tab that is off screen and has no view waits until the tab is woken (R1).
- **A load counts as use** (`Tab::last_used`, set by `TabLoadBegan`). Without it the woken tab kept the time it was last on screen, and the next tick put it back to sleep. The event is only the engine's own loads: a page that reloads itself does not stay awake by it.
- The texts of `navigate` and `snapshot` in `emblem-mcp`, and its README, say so.

A woken tab has no back list of the page it slept with. That was so before too, once it was woken.

A script may keep 64 tabs it opened; a tab of the person's that it wakes is not counted there. It sleeps again by the normal rule, and memory pressure still puts it to sleep.

## Checks
- The real app in a test world, over `emblem-mcp`, no mouse: a tab put to sleep, then `navigate`, `wait_for`, `snapshot`. 0.1.7 refuses both; now the page is read in 0.1 s, and the selected tab stays.
- Engine tests: asleep, restored and never loaded, crashed, and a sleeping reader tab; each still awake after the next tick; asleep again when its time has come.
- Four parts broken on purpose, one at a time: a test failed each time.
- `scripts/ci-local.sh` runs before the push; its counts are in the pull request.

## Not run
- A restored tab and a crashed one in the real app: engine tests only.
- An approved agent session. It uses the same command.
- Windows: the PC is off until January. What to check is in `docs/emblem/windows-status.md`.
