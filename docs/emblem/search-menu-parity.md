# Search's menu bar, item by item, against Emblem's

This plans the tasks that follow P3d. Search's menus are the spec: `Sources/Search/App.swift` (the menus) and `Sources/Search/Shortcuts.swift` (the shortcut of each item, `Command.all`). Emblem's menus are `apps/emblem/src/menu.rs` and every key is in `crates/emblem-blueprint/src/keymap.rs` (the one table: commands, the window's keys and the Mac's standard keys).

Status words: **has** (was there before P3d), **added in P3d** (the first round: the standard menus, Close Window, Pin or Unpin, next and previous tab), **added in round 2** (Duplicate Tab, Copy Address, Copy Clean Link, Paste and Go, Close Other Tabs, page zoom), **buildable now** (every part exists; a small task), **needs feature X** (a new view or system call), **P5** (spaces, profiles, several windows), **not planned**.

Keys that differ: Search has `⌘1` to `⌘9` for tabs too (`Shortcuts.swift` reserves them; it has no menu items for them, Emblem shows "Tab 1" to "Last Tab"), and uses `⌃1` to `⌃9` for spaces. Search's `⌃Tab` is the recent-tab switcher (most recently used first); Emblem's is plain next tab, and `⇧⌘]` and `⇧⌘[` are the linear steps in both. `⌥⌘B` for the bookmarks page is Emblem's (Safari's; Search has no key for it).

**Menu order.** Search's order is File, Edit, View, Tabs, Bookmarks, History (Back and Forward are in Tabs); Emblem's is File, Edit, View, History, Bookmarks, Tabs, then Window and Help. Moving them is a one-line reorder in `menu.rs` if the owner wants it.

## Emblem (the app menu; Search's "Search")

| Search menu item | Search shortcut | Emblem status | Note |
|---|---|---|---|
| About Search | none | added in P3d | AppKit's standard panel with the name, the version and the MIT credit line for Search; the bundled app shows its own icon and `Info.plist` version. |
| Check for Updates… | none | has (one state) | `update.checkNow`. No key, as in any Mac app. Search's item changes with the updater (Checking…, Install Update, Downloading Update…, Restart to Update, Download Update…, `App.swift` `UpdateMenuItem`); Emblem's is one static line and the states are on the Settings page (needs feature: dynamic menu state). |
| Settings… | `⌘,` | has | `page.open {settings}`. |
| Welcome… | none | needs feature: a Welcome page | No such page in Emblem yet. |
| Passwords… | `⌥⌘L` | needs feature: the password manager's view | The vault only offers (R7); the manager is a later view. |
| Services | none | added in P3d | AppKit fills it. |
| Hide Search, Hide Others, Show All | `⌘H`, `⌥⌘H`, none | added in P3d | GPUI's `App::hide`, `hide_other_apps`, `unhide_other_apps`. Emblem's own `⇧⌘H` (Hide Part of the Page) stays clear of `⌘H`. |
| Quit Search | `⌘Q` | has | Search can ask first (Settings, General): Emblem never asks (needs feature: a confirm-quit setting). |
| Help > Send Feedback… | none | not planned | Emblem has no feedback channel and the network is an allow-list (R2). Its Help menu is AppKit's search field only, which finds any menu item. |

## File

| Search menu item | Search shortcut | Emblem status | Note |
|---|---|---|---|
| New Window | `⌘N` | P5 | One window by design (ADR-001 F1; several windows are F14). Search's Dock menu has New Window too (`Links.swift`); Emblem has no Dock menu. |
| Profile > (profiles), New Profile… | none | P5 | Search shows it once there is more than one profile. |
| New Tab | `⌘T` | has | `tab.new`. |
| New Private Tab | `⇧⌘N` | has | `tab.newPrivate`. |
| Reopen Closed Tab | `⇧⌘T` | has | `tab.reopen`. Search greys it when nothing was closed; Emblem leaves it always enabled (needs feature: dynamic enabling of menu items). |
| Open Address… | `⌘L` | has | In Emblem's Tabs menu as "Open Location…" (`field.focus`). |
| Bring Things Over… | none | needs feature: import from other browsers | Emblem imports a bookmarks HTML file from the Bookmarks page (`bookmark.import`, the page runs the file panel); a menu item needs the panel lifted out of the page. |
| Close Tab | `⌘W` | has | `tab.close`. |
| Close Window | `⇧⌘W` | added in P3d | Does what the red button does: closes the one window, which quits the app (`Browser::quit`). Search keeps running after its last window closes; Emblem has always quit. See "Still open" in the devlog. |
| Share… | none | needs feature: sharing (the share picker) | |
| Save Page As… | none | needs feature: save page | |
| Export as PDF… | none | needs feature: export PDF | |
| Print… | `⌘P` | needs feature: print | `⌘P` is free in Emblem's keymap. |

## Edit

| Search menu item | Search shortcut | Emblem status | Note |
|---|---|---|---|
| Undo, Redo, Cut, Copy, Paste, Select All | `⌘Z`, `⇧⌘Z`, `⌘X`, `⌘C`, `⌘V`, `⌘A` | has | Now in the keymap table (`SystemAction`), not hard-coded in the app. AppKit adds AutoFill, Start Dictation and Emoji & Symbols. |
| Copy Clean Link | `⌥⇧⌘C` | added in round 2 | `tab.copyCleanLink`: the address without a user name and password and without click IDs (`strip_click_ids`), put on the clipboard by the app (`Effect::CopyText`; a test world never touches the clipboard). Says "Clean link copied". |
| Find on Page… | `⌘F` | has | The find bar. |
| Find Next, Find Previous | `⌘G`, `⇧⌘G` | has | |
| Substitutions, Spelling and Grammar | none | needs feature: text-checking settings | Per-page WebKit preferences; low priority. |

## View

| Search menu item | Search shortcut | Emblem status | Note |
|---|---|---|---|
| Show Tabs in Sidebar | `⇧⌘S` | has | "Move Tabs to the Side or Top", `window.toggleTabsPosition`. |
| Hide Sidebar / Hide Tab Bar | `⌘S` | has | "Show or Hide Sidebar", `window.toggleSidebar`. |
| Tabs Wear (the glyph picker) | none | needs feature: tab glyph styles | |
| Fold All Groups, Unfold All Groups | `⌥⌘[`, `⌥⌘]` | needs feature: tab groups | ADR-001 F1 lists groups as a non-goal for now. |
| Reload Page | `⌘R` | has | `tab.reload`. |
| Reload Page From Origin | `⌥⌘R` | buildable now | A `fromOrigin` parameter on `tab.reload` and `WKWebView.reloadFromOrigin`; the key is free. |
| Reading Mode | `⇧⌘R` | has | "Show Reader", `reader.toggle`. |
| Float Video | `⇧⌘P` | has | "Picture in Picture", `pip.toggle`. |
| Side Panel > … | none | needs feature: websites in a side panel | Off by default in Search too. |
| Darken This Site, Pause Darkening | `⇧⌘D`, `⌥⇧⌘D` | needs feature: dark pages | Off by default in Search too. |
| Summarize Page, Ask About This Page… | none | needs feature: AI | R6: a flag off by default, and R2 for the network. |
| Hide Elements… | `⇧⌘H` | has | "Hide Part of the Page…", `curtain.pick`. |
| Hidden on This Site… | `⇧⌘U` | has | "Show What I Hid", `curtain.list`. |
| Zoom In, Zoom Out, Actual Size | `⌘+`, `⌘-`, `⌘0` | added in round 2 | `page.zoom {step}`: a tenth a press (×1.1, as Search), 30 % to 500 % (Search: 40 % to 300 %), `WKWebView.pageZoom`. Remembered **per site in memory** for normal tabs (a private tab remembers no site: its level is the tab's own and goes with it); every view a tab gets (a new tab, a copy, a woken or reopened tab) is given its site's level; a zoom is forgotten at quit: keeping it is needs feature: a store table for per-site zoom. `⌘=` also zooms in. |
| Web Inspector, JavaScript Console, Inspect Element | `⌥⌘I`, `⌥⌘J`, `⌥⌘C` | needs feature: web inspector | |
| (AppKit) Enter Full Screen | none | AppKit adds it | Seen in the View menu of the running app. |

## Tabs

| Search menu item | Search shortcut | Emblem status | Note |
|---|---|---|---|
| Back, Forward | `⌘[`, `⌘]` | has | In Emblem's History menu (Search puts them in Tabs). |
| Next Tab, Previous Tab | `⇧⌘]`, `⇧⌘[` | added in P3d | The menu shows these; `⌃Tab` and `⌃⇧Tab` still work (the same commands). Not yet driven with a page focused. |
| Switch to Recent Tab | `⌃Tab` | needs feature: the recent-tab switcher | In Emblem `⌃Tab` is plain next tab, not most-recent-first. |
| Search Tabs… | `⌘K` | needs feature: tab search | |
| Split Current Page, Focus Left Page, Focus Right Page, Focus Other Page, Swap Pages, Separate Split Tabs, Close Both Pages | `⌥⌘N`, `⌃←`, `⌃→`, none, none, none, none | needs feature: split view | Off by default in Search too. |
| Pin Tab, Unpin Tab | none | added in P3d | One item, "Pin or Unpin Tab": it runs the engine's `tab.pin` for the selected tab with the opposite of what it is. Nothing in the window ran `tab.pin` before. Greyed when no tab is selected (see "Dynamic menu state" below). |
| Pin Tab as Row, Show Pin as Square or Row, Change Letter | none | needs feature: pin rows and letters | |
| Rename Tab | none | needs feature: tab rename | |
| Duplicate Tab | `⌘D` | added in round 2 | `tab.duplicate`: the same page in a new tab beside it, selected; a private tab is copied as a private tab on its own store (a sign-in carries over, R4). A blank tab, an Emblem page and a reading view say "This tab has no web page to copy." |
| Copy Address | `⇧⌘C` | added in round 2 | `tab.copyAddress`: the address without a user name and password. Says "Address copied". |
| Copy as Markdown Link | none | buildable now | `Effect::CopyText` exists; it needs a `tab.copyMarkdownLink` that escapes the title (Search's `markdownLink`). |
| Paste and Go | `⇧⌘V` | added in round 2 | The window reads the clipboard on the key press or the menu click (nothing fills itself, R7) and runs `field.submit {text}`: an address or a search, in the selected tab. One line only: text of more than one line (or over 2 MiB) is refused with a notice, because a copied paragraph would run into one `http(s)` address with blanks in it. **The chord yields to typing**, as Search's does: with the address field, a dialog's or page's text input, or the find bar focused, `⇧⌘V` is a plain paste into it (the field's own paste); with a web page selected, the page is asked first (`page.editing`: does the page have the keyboard, and is its focused element a text field, a text area, a content-editable element, a content-editable body or `designMode`, an open shadow root's field, a frame, a custom element or shadow roots nested more than eight deep? the last four cannot be looked into and fail closed), and a page that is being typed in, or does not answer in 2 s, is left alone **with a line in the notice bar** ("a text field on the page has the keyboard" or "the page could not be asked"); an answer that arrives after the person switched to another tab does nothing. **The loss, an owner decision: a web page no longer receives `⇧⌘V` (paste without formatting in Google Docs, Notion, Gmail) while a field of it has the keyboard; the alternative is another accelerator.** **The menu item (Edit > Tabs > Paste and Go) always runs, without the page question** (it is a separate action that shows the chord's key through a binding in a context no window has): a person who clicks a menu item is not typing into a page. |
| Close Other Tabs | none | added in round 2 | `tab.closeOthers`: every tab but the selected one and the pinned ones, each closed as `tab.close` closes it (a normal tab goes on the reopen list, which holds the last 20, so `⇧⌘T` brings back no more than that, and the notice says how many cannot be brought back, whether past the 20 or because a private or reading tab is never on the list, R4). Nothing asks first, as in Search; a confirmation is the owner's call. |
| Stop Sound in Tab | `⇧⌘M` | needs feature: tab audio | `⌘M` is Minimize, so this one is `⇧⌘M`. |
| Space 1 to Space 9 | `⌃1` to `⌃9` | P5 | Spaces. |
| Tab 1 to Tab 8, Last Tab (Search has the keys, no items) | `⌘1` to `⌘9` | has | ADR-001 F1; Emblem also shows them as menu items. |

## Bookmarks

| Search menu item | Search shortcut | Emblem status | Note |
|---|---|---|---|
| Add This Page / Edit Bookmark… | `⇧⌘B` | has (add) | "Add Bookmark", `bookmark.add`. The edit form when the page is already kept needs feature: a bookmark edit sheet (renaming is on the Bookmarks page). |
| Show Bookmarks… | none | has | "Show Bookmarks", `⌥⌘B`. |
| Show Bookmarks Bar | none | has (Settings) | The `bookmarks_bar` flag. A menu item needs feature: a toggle-a-setting action (a checkmark item). |
| The bookmarks themselves, listed in the menu | none | needs feature: a bookmarks submenu rebuilt on change | |

## History

| Search menu item | Search shortcut | Emblem status | Note |
|---|---|---|---|
| Recently Visited, Recently Closed (lists) | none | needs feature: menu items built from the history and closed tabs | |
| Show History… | `⌘Y` | has | "Show All History". |
| Downloads… | `⇧⌘J` | has | "Show Downloads", in Emblem's View menu (Search: History). Move it when the menus are next touched. |
| Clear Browsing Data… | `⇧⌘⌫` | needs feature: a clear sheet reachable from the menu | `history.clear {range}` exists, and the History page's Clear… asks first. A key that clears with no question is wrong, so no menu item until the sheet can be opened from it. |
| Clear History | none | needs feature: as above | |

## Window and Help (standard menus)

| Search menu item | Search shortcut | Emblem status | Note |
|---|---|---|---|
| Minimize | `⌘M` | added in P3d | AppKit's window menu (GPUI hands the menu named "Window" to `NSApp.windowsMenu`, so AppKit adds Fill, Center, Move & Resize, the tiles and the window list). |
| Zoom | none | added in P3d | |
| Bring All to Front | none | added in P3d | |
| Help search field | none | added in P3d | `emblem_sys_mac::set_help_menu`. |

## Engine commands on the window's surface that no menu item runs

The test `every_window_command_is_in_a_menu_or_listed_with_where_it_is` (`apps/emblem/src/menu.rs`) keeps this list honest: a new command on the window's surface must be a menu item or one more line in `NOT_IN_THE_MENUS`.

| Command | Where the person has it |
|---|---|
| `bookmark.export`, `bookmark.import` | the Bookmarks page (it runs the file panel) |
| `bookmark.move`, `bookmark.newFolder`, `bookmark.remove`, `bookmark.rename` | the Bookmarks page |
| `curtain.remove` | the Hidden page |
| `dialog.answer` | the banner a page's dialog puts up |
| `download.cancel`, `clear`, `pause`, `remove`, `resume`, `reveal` | the Downloads page |
| `field.submit`, `field.suggest`, `tab.navigate` | the address field |
| `history.clear`, `history.remove`, `history.search` | the History page |
| `popup.allowSite`, `popup.open` | the blocked-popups banner |
| `settings.set` | the Settings page |
| `shield.pause` | **nothing: no control runs it** (needs feature: a Shield pause control; Search has no menu item for it either) |
| `tab.move`, `tab.select`, `window.setSidebarWidth` | dragging and clicking |
| `update.install` | the Settings page, by design |

## Dynamic menu state (what GPUI gives for free)

GPUI enables a menu item exactly when some listener takes its action (`App::is_action_available`: the window's focus path, or a global listener). Two things follow, both used in P3d:

- A menu item whose action has nobody listening is greyed. The test `every_menu_action_has_a_handler_or_gpui_would_grey_it` reads the sources for each action's listener.
- An item can be enabled by state when the window listens for its action only then: "Pin or Unpin Tab" is answered by the window root only while a tab is selected, so it is greyed with none. The same would grey Copy Address and Duplicate Tab on a blank tab, Back and Forward at the ends of the history, and Reopen Closed Tab with nothing closed. Changing an item's *words* (Search's "Hide Sidebar" or "Show Sidebar", "Edit Bookmark…" or "Add This Page") still needs the menu rebuilt (`set_menus`), which is the real "dynamic menu state" task, together with lists built from state (Recently Visited, Recently Closed, bookmarks).

## Not done on purpose

- **Print `⌘P`** needs `NSPrintOperation` on the page's view (and the print settings); Save Page As, Export as PDF, Share, the web inspector, split view, the side panel, AI, dark pages, profiles and new windows are later tasks, listed above.
- **Per-site zoom on disk** needs a store table (format stamp) and a Settings entry to clear it.
- **Clear History `⇧⌘⌫`** has no key until the clear sheet can be opened from the menu (see History).

## Next tasks this suggests

1. **Small commands, parts exist**: Copy as Markdown Link (`Effect::CopyText` is there), a from-origin reload `⌥⌘R`, Rename Tab.
2. **Page zoom on disk** (a store table), and **print, save and PDF**, and **the web inspector** `⌥⌘I`, `⌥⌘J`, `⌥⌘C`.
3. **A menu-reachable clear sheet** (History `⇧⌘⌫`), and **toggle-a-setting menu items** (Show Bookmarks Bar).
4. **Dynamic menu state**: items greyed by state through listeners (above), items renamed by state, and lists built from state (Recently Visited, Recently Closed, bookmarks).
5. **Search Tabs `⌘K`**, the recent-tab switcher for `⌃Tab`, pin rows and letters, tab groups.
6. **P5**: New Window `⌘N`, Profile, Spaces `⌃1` to `⌃9`.
