# 2026-12-29: one Dock icon after an update (#208)

After the update from 0.1.9 to 0.1.10 the Dock had two Emblem icons: the pinned one, not running, and one for the app that was open. One app, one process, nothing wrong in the profile.

## Why
At the launch that installs an update, the old process exchanged the app, ran `open -n` on the new one and then exited. For a moment two copies ran. The Dock gives a second copy an icon of its own, and the pinned icon belonged to the first.

Not the exchange of the folders, which was the first guess (the pinned icon's bookmark was stale). Three small pinned test apps, one for each way of exchanging the folder, closed first and opened after, kept one icon each. So the exchange is as it was.

## What landed
- **`emblem-sys-mac::relaunch`:** the old process leaves a small command behind (`/bin/sh`, a fixed text; every path and argument is a word of its own) and exits. The command waits until that process has gone, one second more, and opens the new app. If `open` fails it starts the app's executable, as before. If the process does not go, it opens the app after about ten seconds anyway.
- If the command cannot be started, the new app is opened at once, the old way.
- The log says "the new Emblem opens when this one has gone": it has not opened yet when the line is written.
- `docs/emblem/updates.md` says it, with the way back to one icon.

## Measured
A small app started by the system that reopens itself, its Dock icons counted every 10 ms, not pinned:

| | Two icons at once |
| :--- | :--- |
| the old way | 8 of 8 rounds, and 6 of 6 on a busy Mac |
| waiting for the end, no pause | 0 of 28 on a quiet Mac in this count (seen once before it), 5 of 7 on a busy one |
| waiting, half a second more | 0 of 6, and 0 of 7 on a busy Mac |
| what landed (`relaunch` itself, one second more) | 0 of 6 on a busy Mac |

## `[decided-by-agent]`
- One second, not the half that was enough: it is once per update, and a second icon stays until the person removes it.
- A shell, though the rest of the relaunch has none: something has to outlive the old process, and the system's own `sh` is there whatever the new version is.

## Still open
- **The update from 0.1.10 still shows two icons.** The version that is being replaced does the opening, so this helps from the release after the one that carries it.
- Not run: a whole update of the real app with this in it, pinned. That needs a published release, or the real profile.
- A launch that came from opening a link still does not carry it across, as before.

**Windows:** not affected. It has no automatic updates yet.
