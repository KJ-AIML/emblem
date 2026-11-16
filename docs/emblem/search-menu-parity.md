# Search's menu bar, item by item, against Emblem's

This plans the tasks that follow P3d. Search's menus are the spec: `Sources/Search/App.swift` (the menus) and `Sources/Search/Shortcuts.swift` (the shortcut of each item, `Command.all`). Emblem's menus are `apps/emblem/src/menu.rs` and every key is in `crates/emblem-blueprint/src/keymap.rs` (the one table: commands, the window's keys and the Mac's standard keys).

Status words: **has** (was there before P3d), **added in P3d**, **needs feature X** (a new command, effect or view; not a menu job), **P5** (spaces, profiles, several windows), **not planned**.

Emblem's own keys that Search does not have: `⌘1` to `⌘9` (ADR-001 F1: Search uses `⌃1` to `⌃9` for spaces), `⌃Tab` as plain next tab, `⌥⌘B` for the bookmarks page.

## Emblem (the app menu; Search's "Search")

| Search menu item | Search shortcut | Emblem status | Note |
|---|---|---|---|
| About Search | none | added in P3d | AppKit's standard panel with the name, the version and the MIT credit line for Search; the bundled app shows its own icon and `Info.plist` version. |
| Check for Updates… | none | has | `update.checkNow`. No key, as in any Mac app. |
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
| New Window | `⌘N` | P5 | One window by design (ADR-001 F1; several windows are F14). |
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
| Copy Clean Link | `⌥⇧⌘C` | needs feature: a clipboard write (an effect and a command) | `strip_click_ids` exists in `emblem-domain` and `tab.navigate` uses it. |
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
| Reload Page From Origin | `⌥⌘R` | needs feature: a from-origin reload | `tab.reload` has no such parameter. |
| Reading Mode | `⇧⌘R` | has | "Show Reader", `reader.toggle`. |
| Float Video | `⇧⌘P` | has | "Picture in Picture", `pip.toggle`. |
| Side Panel > … | none | needs feature: websites in a side panel | Off by default in Search too. |
| Darken This Site, Pause Darkening | `⇧⌘D`, `⌥⇧⌘D` | needs feature: dark pages | Off by default in Search too. |
| Summarize Page, Ask About This Page… | none | needs feature: AI | R6: a flag off by default, and R2 for the network. |
| Hide Elements… | `⇧⌘H` | has | "Hide Part of the Page…", `curtain.pick`. |
| Hidden on This Site… | `⇧⌘U` | has | "Show What I Hid", `curtain.list`. |
| Zoom In, Zoom Out, Actual Size | `⌘+`, `⌘-`, `⌘0` | needs feature: page zoom | `⌘0`, `⌘-` and `⌘=` are free in the keymap. |
| Web Inspector, JavaScript Console, Inspect Element | `⌥⌘I`, `⌥⌘J`, `⌥⌘C` | needs feature: web inspector | |
| (AppKit) Enter Full Screen | none | AppKit adds it | Seen in the View menu of the running app. |

## Tabs

| Search menu item | Search shortcut | Emblem status | Note |
|---|---|---|---|
| Back, Forward | `⌘[`, `⌘]` | has | In Emblem's History menu (Search puts them in Tabs). |
| Next Tab, Previous Tab | `⇧⌘]`, `⇧⌘[` | added in P3d | The menu shows these; `⌃Tab` and `⌃⇧Tab` still work (the same commands). |
| Switch to Recent Tab | `⌃Tab` | needs feature: the recent-tab switcher | In Emblem `⌃Tab` is plain next tab, not most-recent-first. |
| Search Tabs… | `⌘K` | needs feature: tab search | |
| Split Current Page, Focus Left Page, Focus Right Page, Focus Other Page, Swap Pages, Separate Split Tabs, Close Both Pages | `⌥⌘N`, `⌃←`, `⌃→`, none, none, none, none | needs feature: split view | Off by default in Search too. |
| Pin Tab, Unpin Tab | none | added in P3d | One item, "Pin or Unpin Tab": it runs the engine's `tab.pin` for the selected tab with the opposite of what it is. Nothing in the window ran `tab.pin` before. |
| Pin Tab as Row, Show Pin as Square or Row, Change Letter | none | needs feature: pin rows and letters | |
| Rename Tab | none | needs feature: tab rename | |
| Duplicate Tab | `⌘D` | needs feature: `tab.duplicate` | `⌘D` is free in Emblem's keymap. |
| Copy Address | `⇧⌘C` | needs feature: a clipboard write | |
| Copy as Markdown Link | none | needs feature: a clipboard write | |
| Paste and Go | `⇧⌘V` | needs feature: a clipboard read into the address field | |
| Close Other Tabs | none | needs feature: `tab.closeOthers` | |
| Stop Sound in Tab | `⇧⌘M` | needs feature: tab audio | `⌘M` is Minimize, so this one is `⇧⌘M`. |
| Space 1 to Space 9 | `⌃1` to `⌃9` | P5 | Spaces. |
| (Emblem only) Tab 1 to Tab 8, Last Tab | `⌘1` to `⌘9` | has | ADR-001 F1. |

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

## Next tasks this suggests

1. **Clipboard**: one effect and port for writing text (and reading it into the field) unlocks Copy Address `⇧⌘C`, Copy Clean Link `⌥⇧⌘C`, Copy as Markdown Link and Paste and Go `⇧⌘V`.
2. **Tab commands**: `tab.duplicate` `⌘D`, `tab.closeOthers`, rename, and a from-origin reload `⌥⌘R`.
3. **Page zoom** `⌘+`, `⌘-`, `⌘0`; **print, save and PDF**; **the web inspector** `⌥⌘I`, `⌥⌘J`, `⌥⌘C`.
4. **A menu-reachable clear sheet** (History `⇧⌘⌫`), and **toggle-a-setting menu items** (Show Bookmarks Bar).
5. **Dynamic menu state**: enabling and renaming items from the window's state (Reopen Closed Tab, Back, Forward, Pin or Unpin), and lists built from state (Recently Visited, Recently Closed, bookmarks).
6. **P5**: New Window `⌘N`, Profile, Spaces `⌃1` to `⌃9`.
