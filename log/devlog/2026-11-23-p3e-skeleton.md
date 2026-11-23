# 2026-11-23: P3e Task 0, the shared skeleton for page tools and menu parity

Branch `p3e-base` from `main` 421a9e0. Plan: `docs/emblem/2026-11-23-emblem-p3e-page-tools-plan.md`
("Shared skeleton", "Task 0"). Streams A, B and C branch from the last commit of this branch.

## What landed

- **Blueprint.** Flags `web_inspector` (Settings > Advanced) and `tab_switching` (Settings > Tabs),
  default off, read tolerantly, with the plan's words. The keymap's `KeyBinding` and `WindowKey`
  have `flag` / `unless`; new rows: ⌘P `page.print`, ⌥⌘R `tab.reload {"fromOrigin":true}`, ⌘.
  `tab.stop`, ⇧⌘M `tab.stopSound`, ⌥⌘I/J/C `page.inspect {panel}` (only with `web_inspector`); the
  two ⌃Tab command rows are `unless` `tab_switching`; window keys ⌘K `SearchTabs`, ⌃Tab `RecentTab`,
  ⌃⇧Tab `RecentTabBack` (all three only with `tab_switching`) and ⇧⌘⌫ `ClearHistory` (always).
- **Domain.** `Tab.name`, `clean_tab_name`, `Tab::label`, `Event::TabRenamed` (real `apply` on the
  current or a parked strip; the tab's persistence; the store's `Persisted::from_event` writes the
  session, no `_` arm), the session's `name` (written only when there is one; an old document loads
  with none; a stored name is cleaned on read). Stubs: `tabs::find_open`, `tabs::recent_ring`,
  `History::recent` (empty answers). `BrowserState::has_inspector` (see the differences below).
- **Engine.** `SaveKind`, `InspectPanel`, the eight `Effect` variants, `Capabilities::inspector`,
  `WebEvent::PageSaved` routed to its `Wait::Eval` reply as `ScreenshotDone` is (`{"bytes": n}`, or
  `WebEngine` with the reason). `cmds/page_tools.rs` (7 specs, stubs answer `Unavailable` "not built
  yet"), `tab.copyMarkdownLink` and `tab.rename` (stubs), `tab.reload {id?, fromOrigin?}` **done**
  (`Effect::ReloadFromOrigin`, a load), `tab.reopen {tab?}` (params only), `field.suggest {tabs?}`
  (accepted, ignored). The engine's internal-page backstop and `starts_load` know the new effects.
  103 commands became **112**; groups 23 became 24.
- **Web engine and fake.** `emblem-web-wk/src/page_tools.rs`: `impl WkEngine` stubs answering
  `Err("not built yet")`, `has_inspector()` false; the `apply` arms and the effect table. The fake
  records `printed`, `saved`, `inspected`, `stopped`, `reloaded_from_origin`, `paused`, and answers a
  save into `answers` when told (`answering_saves(bytes)`).
- **sys-mac.** `share` (`ScreenRect`, `show`), `lazy_menu` (`LazyItem`, `LazyKind`, `attach`),
  `key_watch` (`WatchedKey`, `start`, `stop`), `panels::choose_save_path`. No `unsafe` in any.
- **App.** The whole new bar (below), `RenameTab`, `MenuModel`'s five fields, flag-aware binding
  (rebinds when `spaces`, `web_inspector` or `tab_switching` changes), the four window-action
  handlers and the `RenameTab` listener calling the stubs, `menu_lists::attach_all` after every
  `set_menus`, `Owed.save_paths` / `Owed.shares` and their consumer calling the `page_tools` stubs,
  the stub files `page_tools.rs`, `menu_lists.rs`, `ui/switcher.rs`, and `FieldMode` /
  `begin_mode` in `ui/field.rs`. The bench `HELP` lists `tab.stop` and `tab.rename`.

Behaviour is today's except the menu bar (order, words, Show Bookmarks Bar, new items answering
"not built yet") and `tab.reload {fromOrigin}` at the engine (in the real app the web engine still
answers `Err` for `ReloadFromOrigin` until Stream A: the load is not marked, nothing hangs).

## Numbers

- Tests (workspace, `cargo test --workspace --no-fail-fast`): 2,623 passed / 124 ignored before
  (the ledger's P6 figure; 2,641 − 18 new = 2,623 checks it), **2,641 passed / 0 failed / 124
  ignored** after. 18 new tests: blueprint 4, domain 5, store 1, engine 2, testkit 1, app 5.
- Gates: layers ok, never-abort ok, purity ok, unsafe ok, commands-complete ok (**112 commands**).
  `cargo fmt --all` clean, `cargo clippy --workspace --all-targets -- -D warnings` clean.
- Mutations: 8, all killed (`.superpowers/sdd/2026-11-23-emblem-p3e-plan/checklist-p3e-0.md`).
- The app was not started (not needed: the bar is tested as data, `TODAYS_MENUS`).

## The public API as compiled (what the streams call or fill)

Blueprint (`emblem_blueprint`):
```rust
pub struct KeyBinding { pub id, pub accel, pub params: Option<&'static str>,
                        pub flag: Option<&'static str>, pub unless: Option<&'static str> }
impl KeyBinding { pub fn is_active(&self, flags: &Flags) -> bool }
pub struct WindowKey { pub action: WindowAction, pub accel, pub flag, pub unless }
impl WindowKey { pub fn is_active(&self, flags: &Flags) -> bool }
pub enum WindowAction { FindOpen, FindNext, FindPrev, PasteAndGo,
                        SearchTabs, RecentTab, RecentTabBack, ClearHistory }
impl Keymap {
    pub fn active_bindings(&self, flags: &Flags) -> Vec<KeyBinding>;
    pub fn active_window_keys(&self, flags: &Flags) -> Vec<WindowKey>;
    pub fn accelerators_for(&self, flags: &Flags) -> Vec<&'static str>;
}
// private constructors: key, with, key_if, with_if, key_unless, window, window_if
Flags { .., pub web_inspector: bool, pub tab_switching: bool }
```
Domain (`emblem_domain`):
```rust
Tab { .., pub name: Option<String> }            // serde default, skipped when None
impl Tab { pub fn label(&self) -> &str }        // name, else non-blank title, else host, else ""
pub const tabs::TAB_NAME_MAX: usize = 100;
pub fn clean_tab_name(raw: &str) -> Option<String>   // also emblem_domain::tabs::clean_tab_name
Event::TabRenamed { id: TabId, name: Option<String> }
SessionTab { .., pub name: Option<String> }
pub fn tabs::find_open(strip: &Strip, query: &str, cap: usize) -> Vec<TabId>   // B, stub
pub fn tabs::recent_ring(strip: &Strip, cap: usize) -> Vec<TabId>              // C, stub
impl History { pub fn recent(&self, n: usize) -> Vec<&history::Entry> }        // C, stub
BrowserState { .., pub has_inspector: bool }    // false by default; the app sets it
```
`Entry` is the history module's own row type: `emblem_domain::history::Entry {url, title, count, last}`.

Engine (`emblem_engine`):
```rust
pub enum SaveKind { Pdf, WebArchive }           // serde lowercase; fn extension(self) -> &'static str
pub enum InspectPanel { Inspector, Console, Element }   // serde lowercase, JsonSchema
Effect::Print { tab } | ChooseSavePath { tab, kind, name: String }
     | SavePage { tab, kind, path: String, reply: ReplyId } | Share { url: SiteUrl }
     | Inspect { tab, panel } | StopLoading { tab } | ReloadFromOrigin { tab } | PauseMedia { tab }
Capabilities { .., pub inspector: bool }
WebEvent::PageSaved { reply: ReplyId, value: Result<u64, String> }  // wire: {"type":"pageSaved",..}
pub fn cmds::suggested_file_name(title: &str, host: Option<&str>, kind: SaveKind) -> String // A, stub "Page.<ext>"
pub fn cmds::markdown_link(label: &str, url: &SiteUrl) -> String                          // B, stub ""
// cmds/page_tools.rs (A): PagePrint MaybeTab, PageExportPdf / PageSavePage SaveParams {id?, path?},
//   PageShare MaybeTab, PageInspect InspectParams {id?, panel}, TabStop MaybeTab (UI+SCRIPT),
//   TabStopSound MaybeTab; pub(crate) const NOT_BUILT_YET = "not built yet".
// cmds/tab_menu.rs (B): TabCopyMarkdownLink MaybeTab, TabRename RenameParams {id?, name} (UI+SCRIPT).
// cmds/tab.rs: ReloadParams {id?, fromOrigin}, ReopenParams {tab?} (C fills the Some case).
// cmds/field.rs: SuggestParams { text, tabs: bool }  (B reads `tabs`).
```
Web engine (`emblem-web-wk/src/page_tools.rs`, A): `has_inspector() -> bool`, and on `WkEngine`:
`print_page(tab)`, `save_page(tab, kind, path: &str, reply)`, `inspect(tab, panel)`,
`stop_loading(tab)`, `reload_from_origin(tab)`, `pause_media(tab)`, each
`-> Result<(), WebError>`.

Fake (`emblem_testkit::FakeWeb`): `printed: Vec<TabId>`, `saved: Vec<(TabId, SaveKind, String)>`,
`inspected: Vec<(TabId, InspectPanel)>`, `stopped`, `reloaded_from_origin`, `paused: Vec<TabId>`,
`save_bytes: Option<u64>`, `answers: Vec<WebEvent>` (drain and give to `on_web_event`),
`fn answering_saves(self, bytes: u64) -> FakeWeb`.

sys-mac (`emblem_sys_mac`):
```rust
share::ScreenRect { x, y, width, height: f64 }   // screen points, AppKit's bottom-left origin
share::show(url: &str, anchor: ScreenRect) -> bool                                   // A
lazy_menu::LazyItem { title: String, kind: LazyKind }
lazy_menu::LazyKind { Pick(u64), Submenu(u64), Disabled, Separator }
lazy_menu::attach(menu: &str, submenu: &str, root: u64,
                  provider: Rc<dyn Fn(u64) -> Vec<LazyItem>>, on_pick: Rc<dyn Fn(u64)>) -> bool  // C
key_watch::WatchedKey { Tab { back: bool }, Up, Down, Escape, ControlUp, Other }
key_watch::start(on_event: Box<dyn FnMut(WatchedKey) -> bool>) -> bool; key_watch::stop()  // C
panels::choose_save_path(name: &str, kind_ext: &str, folder: Option<&Path>,
    done: impl FnOnce(Result<Option<PathBuf>, PanelError>) + 'static)   // A; stub calls done(Ok(None)) at once
```
App (`apps/emblem/src`):
```rust
menu::RenameTab (actions!)        app::{SearchTabs, RecentTab, RecentTabBack, ClearHistory} (actions!)
MenuModel { .., pub sidebar_folded, pub tabs_left, pub bookmarks_bar, pub inspector_on, pub switching_on }
impl MenuModel { pub fn key_flags(&self) -> Flags; pub fn sidebar_words(&self) -> &'static str;
                 pub fn tabs_position_words(&self) -> &'static str; pub fn bookmarks_bar_params(&self) -> Value }
app::global_bindings_for(keymap: &Keymap, flags: &Flags) -> Vec<(&'static str, Box<dyn Action>)>
app: fn bind_keys(flags: &Flags, cx), fn rebind(table, flags: &Flags), fn key_specs(flags: &Flags)
app: fn set_menu_bar(model: &MenuModel, browser: &Entity<Browser>, cx)  // then menu_lists::attach_all
wiring::Owed { .., pub save_paths: Vec<(TabId, SaveKind, String)>, pub shares: Vec<SiteUrl> }
page_tools::choose_save_path(browser: &mut Browser, tab: TabId, kind: SaveKind, name: &str, cx: &mut Context<Browser>)  // A
page_tools::share(browser: &mut Browser, url: &SiteUrl, cx: &mut Context<Browser>)                                    // A
menu_lists::{RECENTLY_VISITED, RECENTLY_CLOSED, ALL_BOOKMARKS}: &str; attach_all(browser: &Entity<Browser>, cx: &mut App)  // C
ui::switcher::SwitcherHost (Default, a WindowView field);
ui::switcher::step(host: &mut SwitcherHost, browser: &Entity<Browser>, back: bool, window: &mut Window, cx: &mut App)  // C
ui::pages::history::ask_clear(browser: &Entity<Browser>, page: &Entity<HistoryPage>, window: &mut Window, cx: &mut App)  // C
ui::field::FieldMode { Address, SearchTabs, Rename(TabId) }
ui::field::begin_mode(field: &Entity<Field>, mode: FieldMode, window: &mut Window, cx: &mut App)  // B
WindowView::{search_tabs, recent_tab(back), ask_clear_history}  // called from app.rs's global handlers (deferred)
```
Wiring: app.rs's global handlers (`on_window_view`, deferred like `open_space_card`) run
`SearchTabs`, `RecentTab`, `RecentTabBack`, `ClearHistory` on the main window; `RenameTab` is the
window's listener while a tab is selected (as `TogglePin`).

## The bar (flags off, a fresh window): `TODAYS_MENUS`

Emblem (unchanged) · **File**: New Tab, New Private Tab, Reopen Closed Tab, -, Open Location… ⌘L,
-, Close Tab, Close Window, -, Share…, Save Page As…, Export as PDF…, Print… ⌘P · **Edit**
(unchanged) · **View**: Hide Sidebar ⌘S, Move Tabs to the Top ⇧⌘S, -, Reload Page ⌘R, Reload Page
From Origin ⌥⌘R, Stop Loading ⌘., -, Show Reader, Picture in Picture, -, Hide Part of the Page…,
Show What I Hid, -, Zoom In, Zoom Out, Actual Size [, -, Web Inspector ⌥⌘I, JavaScript Console
⌥⌘J, Inspect Element ⌥⌘C with `web_inspector`] · **Tabs**: Back, Forward, -, Next Tab, Previous Tab
[, Search Tabs… ⌘K with `tab_switching`], -, Tab 1 … Last Tab, - [, Space, Move Tab to Space, -],
Pin or Unpin Tab, Rename Tab…, Duplicate Tab, Copy Address, Copy as Markdown Link, Paste and Go, -,
Close Other Tabs, Stop Sound in Tab ⇧⌘M · **Bookmarks**: Add Bookmark, Show Bookmarks, Show
Bookmarks Bar (check), -, All Bookmarks ▸ · **History**: Recently Visited ▸, Recently Closed ▸, -,
Show All History ⌘Y, Show Downloads ⇧⌘J, -, Clear History… ⇧⌘⌫ · Window · Help.

## [decided-by-agent]

1. **`BrowserState::has_inspector`** (not in the plan's list): `available` sees only the state, so
   `page.inspect`'s capability check needs the capability in the state, as `pip_missing` does for
   PiP. Positive and false by default (an unknown capability is "not there"); plumbed through
   `LaunchFacts.has_inspector` (`main.rs`: `caps.inspector`) and kept across a profile switch
   (`profiles.rs`). Stream A only flips `page_tools::has_inspector()`.
2. **`Owed`, not `AppEffects`**: the app's struct is called `Owed` (wiring.rs); the two fields went
   there.
3. **Top-mode words for ⌘S.** In Top mode ⌘S changes nothing on screen (the fold applies only to a
   sidebar; the P5 notice already says "⌘S does nothing there"), so the item keeps the neutral
   "Show or Hide Sidebar" there; Left mode says Hide Sidebar / Show Sidebar. The tabs item says
   "Move Tabs to the Top" / "Move Tabs to the Sidebar", and the P5 top-mode notice now says "Choose
   View > Move Tabs to the Sidebar" (it named the old item).
4. **Words kept from today**: "Show Reader", "Picture in Picture", "Show Bookmarks", "Show All
   History", "Show Downloads", "Open Location…" (Search: Reading Mode, Float Video, Show
   Bookmarks…, Show History…, Downloads…, Open Address…). Only the plan's new words are new.
   "Stop Loading" for ⌘. (Safari's word). View's order is Search's: sidebar items, reload group,
   reader/PiP, hide, zoom, inspector.
5. **Keymap helpers**: `KeyBinding::is_active` and `WindowKey::is_active` (public, small) were added
   for the app; the constructors stay private (`with_if` is written on `key_if`, so no unused one).
   `Keymap::command_for` still reads every binding (⌃Tab answers `tab.selectNext`).
6. **Stub examples** answer `Unavailable` ("not built yet (P3e stub)"), so
   `every_example_runs_as_documented` passes; each stream replaces them with the real ones.
   `page.inspect`'s example is the flag-off refusal (already the real answer).
7. **`PageSaved` waits as `Wait::Eval(tab)`**, as a screenshot does (failed by a close or a crash);
   the engine test uses a screenshot's reply to prove the routing until Stream A makes a save.
8. **`SuggestParams.tabs`** is skipped when false on the wire (`skip_serializing_if = "Not::not"`).
9. **The fake's save answer** goes to `FakeWeb.answers` (the fake cannot call the engine from
   `apply`); a test drains it into `Engine::on_web_event`.
10. **App test helpers**: `app::every_key_flag_on()` (test-only); `global_bindings` (test-only) is
    now "every key-gating flag on"; `keymap_commands` and `window_actions` became test-only (the
    binding goes through `active_bindings` / `window_actions_of`).
11. The three lazy submenus are plain empty GPUI submenus, enabled (a disabled one could not open
    for the delegate). Until Stream C they open empty.
12. Every new menu item has a listener (the source test): page tools are `RunCommand`s; Search
    Tabs…, Clear History… and Rename Tab… are actions with handlers.

## `#[allow(` added

One, as ruling 3 allows: `apps/emblem/src/ui/field.rs`, on `FieldMode`:
`#[allow(dead_code, reason = "P3e skeleton: B removes this")]` (`Address` is not constructed and
`Rename`'s id is not read until Stream B). `grep -rn "P3e skeleton" apps crates` finds exactly
that one line. (The stub examples' notes say "not built yet (P3e stub)".)

## Parity rows this bar changes (for the controller; `docs/emblem/search-menu-parity.md`)

| Search | Emblem after Task 0 | Status |
|---|---|---|
| Menu order File, Edit, View, Tabs, Bookmarks, History | same order | done |
| File > Open Address… | File > Open Location… ⌘L (moved from Tabs) | done |
| File > Share… / Save Page As… / Export as PDF… / Print… | File, same words; ⌘P on Print | item only: "not built yet" until Stream A |
| View > Show/Hide Sidebar | View > Hide Sidebar / Show Sidebar (Left); Show or Hide Sidebar (Top) | done |
| View > Show Tabs in Sidebar (toggle) | View > Move Tabs to the Top / Move Tabs to the Sidebar | done (words, not a check) |
| View > Reload Page From Origin | View > Reload Page From Origin ⌥⌘R | engine done; web engine Stream A |
| toolbar Stop (no menu item) | View > Stop Loading ⌘. | item only: Stream A |
| View > Web Inspector / JavaScript Console / Inspect Element | same, behind `web_inspector` | item only: Stream A |
| Tabs > Back / Forward | Tabs > Back / Forward (moved from History) | done |
| Tabs > Search Tabs… ⌘K | same, behind `tab_switching` | item only: Stream B |
| Tabs > Rename Tab | Tabs > Rename Tab… | item only: Stream B |
| Tabs > Copy as Markdown Link | same | item only: Stream B |
| Tabs > Stop Sound in Tab ⇧⌘M | same | item only: Stream A |
| ⌃Tab recent-tab switcher (no item) | ⌃Tab with `tab_switching` (no item) | key only: Stream C |
| Bookmarks > Show Bookmarks Bar (toggle) | same, a check, runs `settings.set` | done |
| Bookmarks > the tree | Bookmarks > All Bookmarks ▸ (empty) | Stream C |
| History > Recently Visited / Recently Closed | History > Recently Visited ▸ / Recently Closed ▸ (empty) | Stream C |
| History > Downloads… ⇧⌘J | History > Show Downloads ⇧⌘J (moved from View) | done |
| History > Clear Browsing Data… / Clear History | History > Clear History… ⇧⌘⌫ (asks) | item only: Stream C |

## For the stream builders

- **A**: `ReloadFromOrigin` is a load at the engine already (`starts_load`); web-wk must accept it
  and end it with `LoadFinished`. Replace each stub example in `cmds/page_tools.rs`. Flip
  `page_tools::has_inspector()`; the state already carries it (`has_inspector`). `PageSaved`
  routing exists: make the save reply `Wait::Eval(tab)` with a 30 s `Timer`.
- **B**: `begin_mode` gets `&Entity<Field>`; the window calls it for ⌘K (`WindowView::search_tabs`)
  and for Rename Tab… (`FieldMode::Rename(selected)`). Remove the `#[allow(dead_code)]` on
  `FieldMode`. `markdown_link` and `tab.rename` are in `tab_menu.rs`.
- **C**: `attach_all` runs after every `set_menus` (also the first); the submenu names are the
  constants in `menu_lists.rs`. `switcher::step` gets the window's `SwitcherHost`; `ask_clear` gets
  the History page entity. `tab.reopen`'s `ReopenParams.tab` is accepted and ignored.

## Still open

- The app was not driven: the bar is checked as data (`TODAYS_MENUS` and the new menu tests), not
  on screen. The three lazy submenus show empty until Stream C.
- In the real app ⌥⌘R, ⌘P, ⌘., ⇧⌘M answer the web engine's "not built yet" until Stream A (logged,
  no notice beyond today's error path); every other new item answers `Unavailable` "not built yet".
- Older items stand (P6 close-out "Still open").
