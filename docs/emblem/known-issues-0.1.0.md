# Known issues in 0.1.0

Found by driving the release build with a real mouse and keyboard before the first release (three passes, about 125 controls, test worlds only). None of these loses data or breaks browsing. They are listed so nobody has to find them by surprise. Only the first item is planned for a specific release; the rest are not scheduled yet.

## Worth knowing

| Issue | What you see | Status |
|---|---|---|
| No message when a page cannot be loaded | A wrong address or a server that is down leaves the previous page on screen and shows nothing. It can feel like the app is stuck. | Planned for 0.1.1 (a "can't reach this address" notice) |
| macOS asks "find devices on local networks" | The first time a page on your own network (a router page, a dev server) is opened, macOS shows its permission prompt. Emblem does not yet explain it in the prompt text. | Not scheduled |
| Pausing a download the server cannot resume | If the server does not support resuming, Pause ends the download as Failed and there is no Resume button. Start it again from the page. | Not scheduled |
| A download starting gives no sign | There is no badge on the Downloads button while a file is coming in; open the Downloads page to see it. | Not scheduled |
| Settings is not keyboard-operable | The switches and steppers on the Settings page cannot be reached with Tab. Use the mouse. | Not scheduled |

## Smaller

- Dialog banners (JavaScript alert, confirm, sign-in) are answered with the mouse. The keyboard answers only while a text field in the banner has focus. This is on purpose: it stops a page from tricking a key press into "OK".
- A page's `window.open` call gets no window object back, even after "Always allow" for pop-ups on that site.
- The blocked pop-ups bar does not always refresh after you change the choice.
- There is no right-click menu on a tab in the sidebar.
- The window size is not restored at the next launch.
- With the bookmarks bar on, the last lines of the Settings page (the Web Inspector note) are cut off at the bottom.
- First launch opens the Welcome page next to an empty tab.
- The confirm card for deleting a saved password does not name the entry. The tab-position choice in Settings does not close with Esc.

## Not in 0.1.0 (by plan)

Several windows and split view (0.2), extensions (0.3), passkeys and security keys, Windows and Linux. See the [README](../../README.md) and [ROADMAP.md](../../ROADMAP.md).
