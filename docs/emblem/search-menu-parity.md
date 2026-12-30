# Search's menu bar, item by item, against Emblem's

This plans the tasks that follow P3d; updated after P3e (page tools and menu parity, 2026-11-23). Search's menus are the spec: `Sources/Search/App.swift` (the menus) and `Sources/Search/Shortcuts.swift` (the shortcut of each item, `Command.all`). Emblem's menus are `apps/emblem/src/menu.rs` and every key is in `crates/emblem-blueprint/src/keymap.rs` (the one table: commands, the window's keys and the Mac's standard keys).

Status words: **has** (was there before P3d), **added in P3d** (the first round: the standard menus, Close Window, Pin or Unpin, next and previous tab), **added in round 2** (Duplicate Tab, Copy Address, Copy Clean Link, Paste and Go, Close Other Tabs, page zoom), **added in P5a** (spaces and profiles, behind the `spaces` flag: the Profile, Space and Move Tab to Space menus and `⌃1` to `⌃9`), **added in P3e** (page tools, menu words and checks that follow the state, lists built lazily from the state, Search Tabs and the recent-tab switcher behind the `tab_switching` flag, the Web Inspector behind the `web_inspector` flag, Search's menu order), **buildable now** (every part exists; a small task), **needs feature X** (a new view or system call), **P5** (spaces, profiles, several windows), **not planned**.

Keys that differ: Search has `⌘1` to `⌘9` for tabs too (`Shortcuts.swift` reserves them; it has no menu items for them, Emblem shows "Tab 1" to "Last Tab"), and uses `⌃1` to `⌃9` for spaces. Search's `⌃Tab` is the recent-tab switcher (most recently used first); Emblem's is the same switcher with the `tab_switching` flag on (P3e) and plain next tab with it off (the default), and `⇧⌘]` and `⇧⌘[` are the linear steps in both. `⌘K` (Search Tabs) is Emblem's only with `tab_switching` on; with it off the key reaches the page. `⌥⌘I`, `⌥⌘J`, `⌥⌘C` are Emblem's only with `web_inspector` on. `⌥⌘B` for the bookmarks page is Emblem's (Safari's; Search has no key for it).

**Menu order.** Search's order is File, Edit, View, Tabs, Bookmarks, History (Back and Forward are in Tabs). Emblem's is the same since P3e (then Window and Help): Back and Forward moved into Tabs, Open Location… `⌘L` into File, Show Downloads `⇧⌘J` into History, and File ends with Share…, Save Page As…, Export as PDF…, Print… `⌘P`. The flags-off bar is `TODAYS_MENUS` in `apps/emblem/src/menu.rs`; the running app's bar was read through System Events on 2026-11-23 and matched it line for line (AppKit adds AutoFill, Start Dictation, Emoji & Symbols, Enter Full Screen and its Window items).

## Emblem (the app menu; Search's "Search")

| Search menu item | Search shortcut | Emblem status | Note |
|---|---|---|---|
| About Search | none | added in P3d | AppKit's standard panel with the name, the version and the MIT credit line for Search; the bundled app shows its own icon and `Info.plist` version. |
| Check for Updates… | none | has (one state) | `update.checkNow`. No key, as in any Mac app. Search's item changes with the updater (Checking…, Install Update, Downloading Update…, Restart to Update, Download Update…, `App.swift` `UpdateMenuItem`); Emblem's is one static line and the states are on the Settings page (needs feature: dynamic menu state). |
| Settings… | `⌘,` | has | `page.open {settings}`. |
| Welcome… | none | added (issue #4, Peel) | `page.open {welcome}`: the first-run page (`emblem://welcome`, a GPUI page, no web view): tab position, Spaces with an accent, bookmark import. Right after About Emblem; no key, as in Search. Shown once on its own to a new profile (`Settings::welcome_shown`). |
| Passwords… | `⌥⌘L` | added in P4 (behind `passwords`, default off) | `page.open {passwords}`: the Passwords page (Show and Copy behind Touch ID or the Mac's password, the copy cleared after 90 s; Add, Edit, Remove with Cancel as the default; Never-saved sites; Import from a CSV file or Search's keychain, with Move to Trash for the file). With the flag off the page lists nothing and says to turn Passwords on in Settings. The keychain is the login keychain (ADR-005, Proposed). Driven in a test world at P4's close-out (`log/devlog/2026-11-23-p4-close-out.md`). |
| Services | none | added in P3d | AppKit fills it. |
| Hide Search, Hide Others, Show All | `⌘H`, `⌥⌘H`, none | added in P3d | GPUI's `App::hide`, `hide_other_apps`, `unhide_other_apps`. Emblem's own `⇧⌘H` (Hide Part of the Page) stays clear of `⌘H`. |
| Quit Search | `⌘Q` | has | Search can ask first (Settings, General): Emblem never asks (needs feature: a confirm-quit setting). |
| Help > Send Feedback… | none | not planned | Emblem has no feedback channel and the network is an allow-list (R2). Its Help menu is AppKit's search field only, which finds any menu item. |

## File

| Search menu item | Search shortcut | Emblem status | Note |
|---|---|---|---|
| New Window | `⌘N` | added in #29 (flag) | `window.new`, shown and bound only with the `several_windows` flag on (Settings, default off, R6). Emblem's Dock menu has New Window too, as Search's does (`Links.swift`). Beyond Search: File > Reopen Closed Window and Tabs > Move Tab to New Window. macOS only for now (`G-18`). |
| Profile > (profiles), New Profile… | none | added in P5a | File > Profile, only with the `spaces` flag on. The profiles are listed (a check on the current one, `profile.switch`) once there are two; New Profile… is there from the first, and so is Rename Profile…; Delete Profile… is there for every profile but Personal. Rename and Delete act on the current profile. The three that need a name or a confirmation end in an ellipsis and open a card of the sidebar foot (`app::open_space_card`; the integration wires the card), so a menu never asks. Search's menu has no Rename or Delete (they are in its Settings card). |
| New Tab | `⌘T` | has | `tab.new`. |
| New Private Tab | `⇧⌘N` | has | `tab.newPrivate`. |
| Reopen Closed Tab | `⇧⌘T` | has | `tab.reopen` (P3e: `tab.reopen {tab}` reopens one given closed tab, which History > Recently Closed uses). Search greys it when nothing was closed; Emblem leaves it always enabled (needs feature: dynamic enabling of menu items). |
| Open Address… | `⌘L` | has (moved in P3e) | File > "Open Location…" (`field.focus`; in the Tabs menu before P3e). `⌘L` in the field's Search Tabs or Rename mode ends the mode and edits the address, as Search's `⌘L` always does. The address is the pill in the page's toolbar (P6), which a folded sidebar does not hide: `⌘L` and `⌘T` leave the fold as it is. On a blank tab the new-tab page's search box takes the keyboard. |
| Bring Things Over… | none | needs feature: import from other browsers | Emblem imports a bookmarks HTML file from the Bookmarks page (`bookmark.import`, the page runs the file panel); a menu item needs the panel lifted out of the page. |
| Close Tab | `⌘W` | has | `tab.close`. |
| Close Window | `⇧⌘W` | added in P3d | Does what the red button does: closes this window. With another one open (#29) that one stays; closing the last one quits the app (`Browser::quit`). Search keeps running after its last window closes; Emblem has always quit. See "Still open" in the devlog. |
| Share… | none | added in P3e | `page.share` (UI only): `NSSharingServicePicker` with the address only, 12 pt in from the page card's top-right. A test world shows nothing and logs one line. |
| Save Page As… | none | added in P3e | `page.savePage`: a web archive (`.webarchive`), `NSSavePanel` sheet in Downloads, Search's name rule (`suggested_file_name`); the web engine writes atomically. A test world saves to `<world>/saved/` with no panel. Says "Saved <name>" or "Couldn't save page". |
| Export as PDF… | none | added in P3e | `page.exportPdf`: `createPDF`, the same panel and name rule, `.pdf`. Says "Saved <name>" or "Couldn't export page". |
| Print… | `⌘P` | added in P3e | `page.print`: `printOperationWithPrintInfo:` with Search's print info, run as a sheet on the window. A page's own `window.print()` is not wired (needs SPI; later). |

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
| Show Tabs in Sidebar | `⇧⌘S` | has (words added in P3e) | `window.toggleTabsPosition`; the item says "Move Tabs to the Top" or "Move Tabs to the Sidebar" by the state (`MenuModel`; words, not a check). |
| Hide Sidebar / Hide Tab Bar | `⌘S` | has (words added in P3e) | `window.toggleSidebar`; the item says "Hide Sidebar" or "Show Sidebar" by the fold (tabs on the left), "Show or Hide Sidebar" with tabs on top. Each toggle rebuilds the bar once (GPUI keeps the old actions: 200 rebuilds grew the footprint by about 0.4 MB, under 0.01 MB a rebuild and inside the idle noise; `log/devlog/2026-11-23-p3e-integration-2.md`). |
| Tabs Wear (the glyph picker) | none | needs feature: tab glyph styles | |
| Fold All Groups, Unfold All Groups | `⌥⌘[`, `⌥⌘]` | needs feature: tab groups | ADR-001 F1 lists groups as a non-goal for now. |
| Reload Page | `⌘R` | has | `tab.reload`. |
| Reload Page From Origin | `⌥⌘R` | added in P3e | `tab.reload {fromOrigin: true}`, `WKWebView.reloadFromOrigin`, a load like Reload (the toolbar shows Stop while it runs). |
| (no item; Search's toolbar stop) | none | added in P3e | View > Stop Loading `⌘.` (Safari's key), `tab.stop` (UI and script): `stopLoading`, and the load always ends (`LoadFinished`) even when stopped before WebKit started it. The toolbar's reload button becomes Stop while loading, as Search's. |
| Reading Mode | `⇧⌘R` | has | "Show Reader", `reader.toggle`. |
| Float Video | `⇧⌘P` | has | "Picture in Picture", `pip.toggle`. |
| Side Panel > … | none | needs feature: websites in a side panel | Off by default in Search too. |
| Darken This Site, Pause Darkening | `⇧⌘D`, `⌥⇧⌘D` | needs feature: dark pages | Off by default in Search too. |
| Summarize Page, Ask About This Page… | none | needs feature: AI | R6: a flag off by default, and R2 for the network. |
| Hide Elements… | `⇧⌘H` | has | "Hide Part of the Page…", `curtain.pick`. |
| Hidden on This Site… | `⇧⌘U` | has | "Show What I Hid", `curtain.list`. |
| Zoom In, Zoom Out, Actual Size | `⌘+`, `⌘-`, `⌘0` | added in round 2 | `page.zoom {step}`: a tenth a press (×1.1, as Search), 30 % to 500 % (Search: 40 % to 300 %), `WKWebView.pageZoom`. Remembered **per site, on disk** (#9: the profile's `zoom` table, one row per site, none at 100 %, at most 500, the site zoomed longest ago goes first) for normal tabs; a private tab remembers no site: its level is the tab's own and goes with it. Every view a tab gets (a new tab, a copy, a woken or reopened tab, the page of a relaunch) is given its site's level. Settings > Privacy > Zoomed sites lists them. `⌘=` also zooms in. |
| Web Inspector, JavaScript Console, Inspect Element | `⌥⌘I`, `⌥⌘J`, `⌥⌘C` | added in P3e (flag) | `page.inspect {panel}`, shown and bound only with the `web_inspector` flag on (Settings > Advanced, default off, R6). The same private WebKit calls as Search, each asked with `respondsToSelector:`; developer extras set lazily on the one view inspected; `isInspectable` never set; a private tab or a reading view is refused. Opens as a detached window (seen 2026-11-23, twice: the integration drive and the final drive of the bench bundle). Closing the inspected tab closes it; turning the flag off closes every inspector and turns developer extras off on every view (`Effect::InspectorOff`, P3e fix F1); developer extras also go off when an inspector closes. |
| (AppKit) Enter Full Screen | none | AppKit adds it | Seen in the View menu of the running app. |

## Tabs

| Search menu item | Search shortcut | Emblem status | Note |
|---|---|---|---|
| Back, Forward | `⌘[`, `⌘]` | has (moved in P3e) | In Tabs, as Search (in History before P3e). |
| Next Tab, Previous Tab | `⇧⌘]`, `⇧⌘[` | added in P3d | The menu shows these; with `tab_switching` off `⌃Tab` and `⌃⇧Tab` are the same commands (driven 2026-11-23). |
| Switch to Recent Tab | `⌃Tab` | added in P3e (flag) | With `tab_switching` on: a ring of this space's tabs, most recently used first (at most 10); a tap goes to the previous tab, holding `⌃` shows a panel after 150 ms, release commits, Esc cancels; nothing is woken until release. A click in the menu bar or a key pressed without `⌃` ends the switch with nothing selected (P3e fix F2; driven: `⌃` held, Tab, then History in the menu bar: the panel went, the selection stayed, no key monitor left); when the key monitor cannot be installed the tap still goes to the previous tab. No previews. Search has no menu item, nor does Emblem. |
| Search Tabs… | `⌘K` | added in P3e (flag) | With `tab_switching` on: the address field's Search Tabs mode (`field.suggest {tabs: true}`): this space's other non-blank tabs, label or address, most recently used first, up to 8 rows; `⌘K` again steps down, Enter picks, Esc ends. No land-on-release of `⌘`. |
| Split Current Page, Focus Left Page, Focus Right Page, Focus Other Page, Swap Pages, Separate Split Tabs, Close Both Pages | `⌥⌘N`, `⌃←`, `⌃→`, none, none, none, none | has (on by default since 0.1.15, ADR-016) | The `split.*` commands, with `split_view` on. Off by default in Search. |
| Pin Tab, Unpin Tab | none | added in P3d | One item, "Pin or Unpin Tab": it runs the engine's `tab.pin` for the selected tab with the opposite of what it is. Nothing in the window ran `tab.pin` before. Greyed when no tab is selected (see "Dynamic menu state" below). |
| Pin Tab as Row, Show Pin as Square or Row, Change Letter | none | needs feature: pin rows and letters | |
| Rename Tab | none | added in P3e | Tabs > Rename Tab… (the field's rename mode), `tab.rename` for scripts. The name is the tab's label everywhere (rows, suggestions, the Markdown link), saved in the session, never for a private tab (R4), and kept by Recently Closed reopen. Enter commits; Esc, Tab or a click elsewhere cancel (Search commits on a click elsewhere). Enter with the text unchanged stores no name (the tab keeps following its title; driven). A name keeps no control, bidi, zero-width or line-separator character (`tabs::clean_tab_name`, the same table as menu titles, `tabs::is_hidden_mark`). Refused at once on a tab with no web page (an internal page, a blank tab) with "This tab has no web page to rename." |
| Duplicate Tab | `⌘D` | added in round 2 | `tab.duplicate`: the same page in a new tab beside it, selected; a private tab is copied as a private tab on its own store (a sign-in carries over, R4). A blank tab, an Emblem page and a reading view say "This tab has no web page to copy." |
| Copy Address | `⇧⌘C` | added in round 2 | `tab.copyAddress`: the address without a user name and password. Says "Address copied". |
| Copy as Markdown Link | none | added in P3e | `tab.copyMarkdownLink`: `[label](url)`, Search's escaping of the label, the URL without credentials and with `(`, `)` and spaces percent-encoded; `<` and a backtick in the label are escaped too, and the label keeps no hidden character (P3e fix F3). Says "Link copied", or "This tab has no web page to copy." when there is none. |
| Paste and Go | `⇧⌘V` | added in round 2 | The window reads the clipboard on the key press or the menu click (nothing fills itself, R7) and runs `field.submit {text}`: an address or a search, in the selected tab. One line only: text of more than one line (or over 2 MiB) is refused with a notice, because a copied paragraph would run into one `http(s)` address with blanks in it. **The chord yields to typing**, as Search's does: with the address field, a dialog's or page's text input, or the find bar focused, `⇧⌘V` is a plain paste into it (the field's own paste); with a web page selected, the page is asked first (`page.editing`: does the page have the keyboard, and is its focused element a text field, a text area, a content-editable element, a content-editable body or `designMode`, an open shadow root's field, a frame, a custom element or shadow roots nested more than eight deep? the last four cannot be looked into and fail closed), and a page that is being typed in, or does not answer in 2 s, is left alone **with a line in the notice bar** ("a text field on the page has the keyboard" or "the page could not be asked"); an answer that arrives after the person switched to another tab does nothing. **The loss, an owner decision: a web page no longer receives `⇧⌘V` (paste without formatting in Google Docs, Notion, Gmail) while a field of it has the keyboard; the alternative is another accelerator.** **The menu item (Tabs > Paste and Go) always runs, without the page question** (it is a separate action that shows the chord's key through a binding in a context no window has): a person who clicks a menu item is not typing into a page. |
| Close Other Tabs | none | added in round 2 | `tab.closeOthers`: every tab but the selected one and the pinned ones, each closed as `tab.close` closes it (a normal tab goes on the reopen list, which holds the last 20, so `⇧⌘T` brings back no more than that, and the notice says how many cannot be brought back, whether past the 20 or because a private or reading tab is never on the list, R4). Nothing asks first, as in Search; a confirmation is the owner's call. |
| Mute Tab, Unmute Tab | none | added in #6 | `tab.mute {id?, muted?}`: the page plays on and is not heard. On the Mac one item, "Mute or Unmute Tab", because the bar is not rebuilt for a tab's state. A tab that plays shows a speaker beside its title, a muted one a crossed-out speaker; a click on it mutes or unmutes. The mute is the tab's: it stays through another page, sleep and a relaunch. On a macOS that has no way to mute, the item says it is not available. |
| Stop Sound in Tab | `⇧⌘M` | added in P3e | `tab.stopSound`: `pauseAllMediaPlayback` (a pause, not a mute), says "Paused". `⌘M` is Minimize, so this one is `⇧⌘M`. |
| Space 1 to Space 9 | `⌃1` to `⌃9` | added in P5a | `space.enterIndex {"index": N}`, bound only while the `spaces` flag is on (the keys are rebound with the menu bar): with it off the keys are not Emblem's and a ⌃1 to ⌃9 reaches the page as before. Search has the keys and no menu items; Emblem shows them as Tabs > Space > (one item per space), with the key on the first nine. If the person turned on Mission Control's own `⌃1` to `⌃9`, macOS takes those keys before the app does and the menu items stay the way in. |
| Space > New Space…, Rename “<current>”…, Next Space, Previous Space | none | added in P5a | Tabs > Space, only with the flag on. New Space… and Rename… open the foot's cards (a notice says where they are when no foot is drawn: tabs on top, sidebar folded); Next and Previous Space are `space.next` and `space.prev` (no key: `⌃Tab` is the tabs'). |
| Move to Space (a tab's menu) | none | added in P5a | Tabs > Move Tab to Space: every space but the current one, `tab.moveToSpace {space}`; the item is greyed with one space. Search has it in a tab's context menu, with New Space… at its foot; Emblem's menu does not. Its tab context menu is a later task. |
| Tab 1 to Tab 8, Last Tab (Search has the keys, no items) | `⌘1` to `⌘9` | has | ADR-001 F1; Emblem also shows them as menu items. |

## Bookmarks

| Search menu item | Search shortcut | Emblem status | Note |
|---|---|---|---|
| Add This Page / Edit Bookmark… | `⇧⌘B` | has (#7) | "Add This Page", `bookmark.add`; on a page that is kept the item says "Edit Bookmark…" and the key opens a card with its name, folder and address (`bookmark.edit`), Save, Cancel and Remove. The item is renamed in place, so visiting pages builds no menu bar. A private tab always says "Add This Page", and adding is refused there. The App Menu has the same row on both systems, except in a private tab. |
| Show Bookmarks… | none | has | "Show Bookmarks", `⌥⌘B`. |
| Show Bookmarks Bar | none | added in P3e | A checkmark item that runs `settings.set {flags.bookmarks_bar: <the opposite>}`; the check follows the flag (driven 2026-11-23). Still in Settings too. |
| The bookmarks themselves, listed in the menu | none | added in P3e | Bookmarks > All Bookmarks ▸, a native submenu filled lazily when opened (folders as submenus, 200 rows a folder then Show All Bookmarks…), never by a bar rebuild. No favicons. |

## History

| Search menu item | Search shortcut | Emblem status | Note |
|---|---|---|---|
| Recently Visited, Recently Closed (lists) | none | added in P3e | History > Recently Visited ▸ (the last 8, title else host) and Recently Closed ▸ (up to 10, a click reopens that tab with its name), lazy submenus rather than Search's inline sections. A private or script tab never appears (R4). Row titles show only what draws (`spaces::shown_text`: no control, bidi, zero-width or line-separator character, one table with tab names). No grouped closes. |
| Show History… | `⌘Y` | has | "Show All History". |
| Downloads… | `⇧⌘J` | has (moved in P3e) | "Show Downloads", in History as Search. |
| Clear Browsing Data… | `⇧⌘⌫` | added in P3e (history), #8 (cookies and site data, cache) | History > Clear Browsing Data… `⇧⌘⌫` opens the History page's Clear… card: what to clear (History is on, Cookies and site data and Cache are off), what it covers (every Space of the profile), and three ranges. A range asks, with Cancel as the default; nothing is cleared without both clicks. "Browsing data cleared." is said when WebKit is done. Windows clears the history only (G-17). |
| Clear History | none | added in P3e | The same item as above (one item, named for what it does). |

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
| `bookmark.edit` | the edit card (Edit Bookmark…, and Edit… on the Bookmarks page) |
| `bookmark.move`, `bookmark.newFolder`, `bookmark.remove`, `bookmark.rename` | the Bookmarks page |
| `curtain.remove` | the Hidden page |
| `dialog.answer` | the banner a page's dialog puts up |
| `download.cancel`, `clear`, `pause`, `remove`, `resume`, `reveal` | the Downloads page |
| `field.submit`, `field.suggest`, `tab.navigate` | the address field |
| `data.clear`, `history.clear`, `history.remove`, `history.search` | the History page |
| `popup.allowSite`, `popup.open` | the blocked-popups banner |
| `settings.set` | the Settings page (and since P3e Bookmarks > Show Bookmarks Bar runs it, so it is no longer listed in `NOT_IN_THE_MENUS`) |
| `zoom.remove`, `zoom.clear` (#9) | the Settings page, Privacy > Zoomed sites: a site's × and Clear all… |
| `shield.pause` | **nothing: no control runs it** (needs feature: a Shield pause control; Search has no menu item for it either) |
| `tab.move`, `tab.select`, `window.setSidebarWidth` | dragging and clicking |
| `space.delete`, `space.move`, `space.rename`, `space.setIcon` (P5a) | the bottom bar's space menu (the chevron, a right click on a dot) and its cards (the test checks these lines only when the space commands exist) |
| `space.setAccent` (P6) | the space menu's Colour card, and the swatch rows of the New Space and Rename cards |
| `update.install` | the Settings page, by design |

## Dynamic menu state (what GPUI gives for free)

GPUI enables a menu item exactly when some listener takes its action (`App::is_action_available`: the window's focus path, or a global listener). Two things follow, both used in P3d:

- A menu item whose action has nobody listening is greyed. The test `every_menu_action_has_a_handler_or_gpui_would_grey_it` reads the sources for each action's listener.
- An item can be enabled by state when the window listens for its action only then: "Pin or Unpin Tab" is answered by the window root only while a tab is selected, so it is greyed with none. The same would grey Copy Address and Duplicate Tab on a blank tab, Back and Forward at the ends of the history, and Reopen Closed Tab with nothing closed. Changing an item's *words* needs the menu rebuilt (`set_menus`). P3e does it through `MenuModel` for Hide/Show Sidebar, the tabs position and the Show Bookmarks Bar check, rebuilt only on a person's toggle (GPUI keeps every old item's action alive, so a rebuild per page visit would leak); "Edit Bookmark…" or "Add This Page" is still to do. Lists built from state (Recently Visited, Recently Closed, bookmarks) are lazy native submenus filled by an `NSMenuDelegate` when opened (`emblem-sys-mac::lazy_menu`), so they cost nothing per visit or close.
- P5a built the first such list: the spaces and profiles. `menu::MenuModel` is what the bar shows of the state (the flag, each space's id and name and the current one, each profile's id and name and the current one); `app` rebuilds the bar with `set_menus` (and names the Help menu again) only when a new model is not equal to the one on show, never per frame. A busy browser (tabs, loads, pins) does not change it. GPUI's macOS menu code ignores an *action* item's `disabled` flag (AppKit asks the app, and the app answers by whether some listener takes the action), so only a greyed *submenu* shows: Move Tab to Space with one space; Next Space and Previous Space look live with one space and the engine answers.

## Not done on purpose

- Print, Save Page As, Export as PDF, Share and the web inspector are done (P3e). A page's own `window.print()`, greying Reopen/Back/Forward by state, favicons in the lazy menus, land-on-release for `⌘K`, split view, the side panel, AI, dark pages and new windows are later tasks, listed above. Spaces and profiles are P5a.

## Next tasks this suggests

Done in P4: Passwords… `⌥⌘L` (behind the `passwords` flag, default off).

Done in P3e: Copy as Markdown Link, Reload From Origin, Rename Tab, Print, Save Page As, Export as PDF, Share, the web inspector, Stop, Stop Sound, Show Bookmarks Bar, Clear History `⇧⌘⌫` (cookies and cache since #8), menu words by state, the three lazy lists, Search Tabs `⌘K`, the recent-tab switcher, Search's menu order.

1. **P4b**: passkeys and security keys while Passwords is on (hidden today), same-origin iframe sign-ins, keyboard selection in the offer list.
2. **Dynamic menu state, the rest**: items greyed by state through listeners (Reopen, Back, Forward), favicons in the lazy menus, grouped closes in Recently Closed.
3. A page's own `window.print()` (SPI), land-on-release for `⌘K`, pin rows and letters, tab groups.
4. **P5**: done: New Window `⌘N` (several windows, #29, macOS), profile and Spaces `⌃1` to `⌃9` (P5a).
