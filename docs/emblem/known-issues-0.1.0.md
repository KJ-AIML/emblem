# Known issues in 0.1.0

Found by driving the release build with a real mouse and keyboard before the first release (four passes, about 200 controls, test worlds only). Most of what those passes found was fixed before the release; what is left is listed here so nobody has to find it by surprise. None of it loses data. Nothing here is scheduled for a particular release.

## Worth knowing

| Issue | What you see |
|---|---|
| macOS asks "find devices on local networks" | The first time a page on your own network (a router page, a dev server) is opened, macOS shows its permission prompt. The bundle does not yet carry a sentence of ours for it. |
| JavaScript alert, confirm and sign-in banners | They are answered with the mouse. The keyboard answers only while a text field in the banner has the focus, and right after the click that raised the banner Return and Esc go to the page. This is on purpose: it stops a page from tricking a key press into "OK". |
| A typed download address can ask "The page started it without a click" | In a tab whose last navigation was already a download, typing another download address shows that question although you typed the address. Choosing **Download** works. |
| Esc does not stop a page that is loading | Use ⌘. or the stop button. |

## Smaller

- A download started by typing its address leaves that address on the tab (the page shown is still the old one), and a page that failed to load keeps the failed address; the session saves it, so a reload or a restore asks for the download or the page again.
- A TLS handshake that fails without a certificate question (error -1200) says nothing.
- Choosing Skip on a Welcome page that was opened beside a page leaves one extra blank tab.
- Tab from the "Add a site" fields in Settings does not move on.
- There is no right-click menu on a tab in the sidebar.
- The window size is not restored at the next launch.
- A page's `window.open` from a pop-up that was allowed returns a window; one that was blocked returns nothing (as in other browsers).
- A normal tab's address suggestions can offer "Switch to tab" for a private tab (the sidebar shows private tabs too).
- For an unknown `emblem://` page the suggestion list still says "Search for …"; choosing it shows the notice and searches nothing.
- A notice that is not about a failed page ("Hidden…", "This tab has no web page to rename.") stays when you switch to another tab.
- A page that failed to load changes its tab's letter icon to the failed host's.
- The Bookmarks menu item still reads "Show Bookmarks Bar" while the bar is shown.
- With about 13 tabs across the top, the selected tab shows only its icon and badge.

## Not in 0.1.0 (by plan)

Several windows and split view (0.2), extensions (0.3), passkeys and security keys, Windows and Linux. See the [README](../../README.md) and [ROADMAP.md](../../ROADMAP.md).
