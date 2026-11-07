# 2026-11-07: internal pages (`emblem://`), `Life::Internal`, `page.open` (P3 Task 1)

P3 Task 1. `emblem://history`, `bookmarks`, `downloads`, `settings` and `reader` are now tabs that GPUI draws, with no web view. Each page is a placeholder (a title and an empty state) until its own task fills it in.

## What landed

- **`emblem-primitives`:**
  - `SiteUrl::parse` accepts the scheme `emblem` with exactly these hosts: `history`, `bookmarks`, `downloads`, `settings`, `reader`. Scheme and host are matched without regard to case and kept in lower case.
  - A user, a password or a port is refused. Any other `emblem:` URL is the new `UrlError::InternalPageUnknown`.
  - New: `SiteUrl::is_internal()`.
- **`emblem-domain`:**
  - New `internal.rs`: `InternalPage::{History, Bookmarks, Downloads, Settings, Reader { tab }}`, with `from_url`, `url`, `host` and `title`.
  - `Life::Internal` (wire name `"internal"`). It has no view. `on_select` never wakes it, and `tick` and pressure never touch it, since they only sleep `Background` tabs.
  - New: `Life::dormant(url)` gives `Internal` for an `emblem://` URL and `Record` otherwise. It is used by `Strip::close`, so a reopened internal page stays internal, and by `SessionDoc::restore`.
  - The session keeps the four standalone pages and restores them as `Internal`.
  - The session drops reader tabs, because their tab id lasts one run. It also drops `emblem:` URLs that are not a page, both on capture and on read.
- **`emblem-engine`:**
  - New `cmds/internal.rs` with `page.open {page}` (UI only). It selects the page's tab, or opens one after the selected tab. `open_page` does the same work for `tab.new`, `tab.navigate` and `field.submit` when given a page's URL, so there is at most one tab per page.
  - `navigate_tab` and `show_page_in`:
    - web → page: the tab drops its view (or the state of a sleeping page) and becomes `Internal`;
    - page → web: the tab becomes `Record`, and the selected one gets a `CreateView`.
  - An `emblem:` URL that is not a page gives `BadParams`.
  - `require_view` returns `Unavailable` ("tab N is an internal page") for an internal tab, so `page.text`, `page.screenshot` and `tab.wait` refuse it.
  - `tab.webEvent` drops late reports about an internal tab, and drops any `Committed` to an `emblem://` URL.
  - `window.probe` shows `life: "internal"`.
  - Engine backstop (`refused_for_internal`): any effect that would create, restore, navigate, reload or evaluate a web view for an internal tab, or load an `emblem://` URL, is refused as an `Internal` effect error.
- **`emblem-blueprint`:**
  - Keymap entries are now `KeyBinding { id, accel, params: Option<&'static str> }` (controller ruling R1).
  - The nine `tab.selectIndex` bindings carry `{"index":N}`.
  - The new `page.open` bindings: `cmd-y` history, `cmd-shift-j` downloads, `cmd-,` settings, `cmd-alt-b` bookmarks.
  - Modifier order is now cmd, ctrl, alt, shift.
- **App:**
  - `RunCommand { id, params: Option<&'static str> }` passes the keymap's params to `execute` as they are. The digit parsing is gone. Text that is not JSON becomes `null`, so the command refuses it.
  - New menu items: Emblem › Settings…, History › Show All History, Bookmarks › Show Bookmarks, View › Show Downloads.
  - New `ui/pages`: `view_for(page) -> PageView` (`RenderOnce`) and `selected_page(strip)`.
  - `page_slot` draws the page over the slot. The selected internal tab has no surface, so every web view is hidden.
  - Window focus: for an internal tab, "focus the page" means GPUI focus on the slot plus `HostView::focus_gpui`, never a web view.
  - The tab row does not dim an internal tab.

## Numbers

- `cargo test --workspace`: all pass (764 `ok` lines). New tests:
  - primitives: `emblem_urls_parse_only_known_hosts`;
  - domain: 3 in `internal`, `internal_tab_never_gets_a_view` and 2 more in `tabs`, the strip reopen test, `session_restores_internal_tabs`, and a session test for dropped tabs;
  - engine `cmds`: `internal_tab_never_gets_a_view`, `page_open_reuses_existing_tab`, `navigating_into_and_out_of_an_internal_page`, `session_restores_internal_tabs`, `probe_shows_internal_tabs_but_page_text_refuses`;
  - engine `execute`: `the_engine_makes_no_view_for_an_internal_page`;
  - app: `pages_view_for_each_page`, `the_slot_draws_a_page_only_for_a_selected_internal_tab`, `every_page_has_a_menu_item`, and a test that params which are not JSON become `null`;
  - blueprint: the keymap tests, rewritten.
- `views_agree` (the engine `World` harness) now also checks, at every step:
  - a tab is `Internal` exactly when its URL is `emblem://`;
  - no Create, Restore, Navigate, Reload, Back or Forward for a tab that is internal now;
  - no Destroy for a tab that was internal before and still is;
  - no web view ever gets an `emblem://` URL.

  It caught the first bug: before the fix, `tab.navigate` sent `Navigate` to `emblem://downloads`.
- `cargo xtask verify`: OK (commands-complete: 32 commands). `scripts/ci-local.sh`: exit 0.
- **Live smoke test** (world `t1p3`):
  - `emblem-bench open emblem://history` → `2`. `raw tab.select {"id":2}` → the History placeholder draws in GPUI.
  - `probe` shows `life: "internal"`.
  - `text 2` and `raw tab.wait` → `unavailable`. `raw page.open` → `surface-denied`.

## Decisions

- `[decided-by-agent]` `InternalPage::url` returns `Option<SiteUrl>`, not the brief's `SiteUrl`. A `SiteUrl` can only be made by parsing, and the lints forbid `unwrap`, `expect` and `panic`. A unit test parses every page's URL.
- `[decided-by-agent]` At most one tab per page is enforced by every opener, not only `page.open`. `tab.new`, `tab.navigate` and `field.submit` with a page's URL select the existing tab, and answer its id. A script never takes the selection.
- `[decided-by-agent]` The session does not keep reader tabs (stale tab id), nor `emblem:` URLs that are not a page.
- `[decided-by-agent]` `page.open` takes only the four pages. The reader is opened from its tab (Task 12).
- `[decided-by-agent]` An internal page opened with `private: true` is a normal tab: it has nothing of its own to keep.

## Still open

- **Reader:** plan decision 5 makes the reader a locked-down web view (`Effect::CreateReaderView`). Today it is `Life::Internal` with no view, so Task 12 has to reconcile the two: either a new life or an exception in the backstop.
- **Restore duplicates:** a hand-edited session with the same page twice restores both tabs. `page.open` then selects the first.
- **Visual check:** page drawing was checked by one screenshot only. `cargo xtask bench demo-local` was not run (it needs `EMBLEM_CI_UI=1`).
- Earlier items from `2026-11-07-web-wk.md` (`window.open`, which is Task 3) still stand.

## Review round 1

These are the controller's rulings, all applied in `fix: harness fails on internal-page refusals; page-title and wait fixes`.

- **The backstop can no longer hide a regression.**
  - The engine's refusal message starts with the new `emblem_engine::INTERNAL_PAGE_REFUSED` (`"refused: an internal page has no web view"`).
  - The `World` harness (`views_agree`) fails on any such entry in `Engine::last_effect_errors()`, after every exec, pending call and web event.
  - Proof: a temporary mutation made `tab.reload` emit `Reload` for an internal tab, and `internal_tab_never_gets_a_view` failed with the refusal. The mutation was reverted.
- **Title:** an internal tab that goes back to the web gets a blank title (`TabTitle ""`), selected or not. The page brings its own when it loads.
- **Waits:** a `TabLife Internal` makes the engine fail that tab's waits at once (`tab.wait`, `page.text`, `page.screenshot`: `Unavailable`). New test: `waits_end_when_a_tab_becomes_an_internal_page`.
- **`pages_view_for_each_page`:** the titles are sorted before `dedup`.
- **Totals:** `scripts/ci-local.sh` exits 0, with 765 `ok` test lines.
