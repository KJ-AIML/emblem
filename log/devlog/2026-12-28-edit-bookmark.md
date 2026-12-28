# 2026-12-28: Edit Bookmark… (#7)

Until now `⇧⌘B` on a page that was kept said "Already bookmarked", or made a second bookmark of it when the first was in another folder.

## What landed
- **A card** with the name, the folder and the address, and **Save**, **Cancel** and **Remove**. `⇧⌘B` (`Ctrl+Shift+B`) opens it on a page that is kept; on any other page the key adds, as before.
- **The menu's words:** "Edit Bookmark…" on a kept page, else "Add This Page" (it was "Add Bookmark"). The App Menu, which Windows has instead of a menu bar, has the same row.
- **Bookmarks page:** a bookmark's row has **Edit…**, the same card, in place of **Rename** and **Move to…**. A folder keeps those two.
- `bookmark.edit {id, title, parent, url}` (window only) changes the three in one event, or none of them.

| Case | What the card does |
|---|---|
| The address is not a web page's | says so while it is typed; Save does nothing |
| The page is in the chosen folder already | the same |
| The chosen folder has gone | the same, and asks for another |
| The page is kept in several folders | says where else it is; only this one changes |
| The bookmark is removed, or another tab, Space or profile comes on screen | closes |
| A private tab | never opens: the key says "nothing from this tab is kept", as for adding (R4), and the menu does not tell that the page is kept |

## `[decided-by-agent]`
- The card is in the **asking pill**: it already is a window over the page with fields and a keyboard. An agent's ask and a page's question come first; what was typed comes back after them.
- The menu item is **renamed in place**. GPUI keeps the actions of every menu bar it was given, so a new bar for each kept page a person visits would grow for as long as Emblem runs. The bookmarks are searched only when the page or the bookmarks change.
- A page kept in several folders: `⇧⌘B` opens the one in the folder it would add to, else the oldest.
- The address is read as the address field reads it, so `example.com` is enough. What the field would search for is refused.
- A blank name is the address. In its own folder a bookmark keeps its place; in another it goes last.
- A click outside does not close the card, or what was typed would be lost.
- The bookmarks bar has no menu of its own, so nothing was added there.
- The list of folders stops at 500 and says how many are left out.

## Run in the real app (Mac, a test world)
- The menu says Add This Page, then Edit Bookmark… once the page is kept, and Add This Page again after Remove.
- The card by keyboard: a Thai name saved with Return and there when the card came back; the folder chosen from the list; `two words` as the address says why and Return saves nothing; Remove.
- `⌘L`'s menu item while typing: the card leaves, the address field has the keyboard, and Escape brings the card back with what was typed.
- Once, on a busy Mac, a picture taken half a second after a folder was chosen shows the card stretched, in the middle of growing. Three pictures of a second run show it right.

## Not run
- Thai through an input method (the test posts finished characters), Edit… on the Bookmarks page, a private tab and the smallest window, by hand.
- Windows: compiled for the domain, engine and web crates only. The app's own shared code was not compiled for it here.
