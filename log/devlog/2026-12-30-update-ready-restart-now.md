# 2026-12-30: An update that is ready says so, with Restart now (#213)

After updating to 0.1.11 the owner pointed out that Emblem never says a new version is there. It was one line in Settings › Updates, and with automatic updates on nothing else spoke. Finishes the first item of #46.

## What landed
- **`ui/update_bar.rs`:** a bar under the address field, in both tab layouts. Downloaded: "Emblem X is ready. Your tabs will come back." with **Restart now** and **Later**. Not downloaded (automatic updates off): "Emblem X is available." with **Install** and **Later**. It stays until it is answered, where a notice goes after 5 seconds. `shown` is the pure part.
- **`Browser::restart`:** leaves the command that opens Emblem after this process has gone (#208's), then takes the quit path. The next launch installs the update as it always did: the updater's own rules are unchanged.
- **`relaunch::reopen_after_exit`:** as `relaunch`, but an error when the waiting command cannot start. Opened at once, the new process would find the profile in use and end, and after the quit there would be no Emblem. Then nothing is quit and the notice bar says what to do.
- **Settings › Updates** has the same **Restart now**.

## `[decided-by-agent]`
- A restart that loses something asks once more in the same bar and says what: running or paused downloads, private tabs, a page using the camera, microphone or screen, an agent at work.
- **Later** is for that version and for a day, kept in memory. There is no timer: the first frame after a day draws the bar again. A check the person asks for brings it back at once.
- It is not a command, so no script, agent or page can restart Emblem.
- With automatic updates on, an offer that failed to install before stays in Settings only, as it was.
- While a download the person asked for runs, the bar says so. One that runs by itself is silent until it is ready.

## Still open
- The version that shows the bar is the one that is running, so the first update that has it is the one after the next release.
- A restart after an update opens Emblem twice (the old one swaps the app, then the new one opens), so it takes a few seconds with no window.
- Windows has no updater (#26, `G-04`).
