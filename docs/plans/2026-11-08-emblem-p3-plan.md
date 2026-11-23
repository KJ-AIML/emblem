# Emblem P3 (Daily driver) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Make Emblem usable as the owner's main browser: pages that open new tabs, downloads, history, bookmarks, settings, find, site icons, safe dialogs, an installable app. Then add reading mode, hide-anything, picture in picture, the updater, and the hardening P2 deferred.

**Architecture:** Unchanged from P0–P2 (ADR-001). Every feature is a pure domain module, plus store tables, commands on the one registry, effects and web events through the ports, and a GPUI view. Two new pieces:
- **Internal pages:** `emblem://history`, `emblem://bookmarks`, `emblem://downloads`, `emblem://settings`. These are tabs that GPUI draws instead of a web view.
- **`emblem-net`:** the only HTTP client, enforcing R2's purpose allow-list.

**Tech stack:** As P0–P2, plus `ureq` (rustls) in `emblem-net` and `minisign-verify` for updates.

**Spec:** `docs/decisions/ADR-001-emblem-design.md`:
- §3: F1 (icons), F7–F9, F11, F13 (MCP), F15;
- §3 "Every adapter must also do…": the checklist items deferred from P2;
- §4: R1–R9;
- §6: P3 row.

Functional reference: `docs/emblem/search-port-inventory.md`. Area rows are cited as "inv #N".

**Port, never depend on:** `repos/Search` (read as spec only; never build, edit or push).

## Global Constraints

Everything in the P0–P2 plan's Global Constraints still holds: toolchain, lints, the unsafe crates, restricted dependencies, purity, command-id format, worlds and folders, socket, lifecycle defaults, budgets, user agent, `EMBLEM_` prefix and bundle id. In addition:

- **`emblem-net` (new crate, L5).** It is the only crate that may depend on an HTTP client (`ureq`).
  - Every request takes a `Purpose`, and each purpose has a fixed host rule. A refused request returns `ErrorCode::EgressDenied`.
  - Purposes in P3:
    - `Favicon`: only a URL the page itself declared, from a normal tab;
    - `Update`: only the feed host set in the blueprint, https only.
  - Requests run on a background worker thread owned by the app. Never on the main thread, and never inside a command.
- **Internal pages.**
  - `SiteUrl::parse` additionally accepts the scheme `emblem` with exactly these hosts: `history`, `bookmarks`, `downloads`, `settings`, `reader`.
  - A tab whose URL is `emblem://…` never gets a web view. It has life `Internal`, and lifecycle never sleeps it.
  - Internal pages are UI-only. The script surface sees them in `window.probe` but can't read their content.
- **New store tables.** Each one follows the P2 pattern: JSON values, tolerant reads, quarantine on unreadable, size caps.

  | Table | Record variant | Kind | Cap |
  |---|---|---|---|
  | `bookmarks` | `Record::Bookmarks(BookmarkTree)` | whole document | 4 MiB |
  | `downloads` | `Record::Download { id, entry }` | per row | 1,000 rows, oldest pruned on load |
  | `icons` | `Record::Icon { site, png }` | per row | `png` ≤ 64 KiB, 2,000 sites, least-recent pruned on load |
  | `curtain` | `Record::CurtainHost { host, rules }` | per row | 200 rules per host |

- **R4 for new data.** Nothing from a private or bench tab is ever persisted: no bookmark added from one (refused), no download row, no icon, no hidden-element rule. Every new event carries persistence from its tab.
- **R6.**
  - Default on, no switch needed: the bookmarks panel, the history panel, the downloads panel, find and reading mode.
  - Behind blueprint flags that default to `false`, with a Settings switch: the bookmarks bar (`bookmarks_bar`, already a flag), floating video on tab switch (`float_on_leave`), and auto-install updates (`auto_update`).
  - The updater's daily check itself is core and on (ADR-001 R6).
- **Idle CPU stays at 0.** Download progress refreshes only while a download is running *and* the downloads page is on screen. No other periodic work is added.
- **Every new FFI callback** goes through `trampoline::guard` (sys-mac) or `wk::guard` (web-wk). No exceptions.

## Plan-level decisions (the owner may veto)

1. **Internal pages are GPUI views inside tabs.** This is Search's model (inv #30): settings, history and the rest are tabs, not floating panels. ⌘Y, ⇧⌘J, ⌘, and ⌥⌘B open or select that page's tab. There is at most one tab per internal page.
2. **Pages that open windows.** `target=_blank`, `window.open` and ⌘-click links become tabs. WebKit requires the new WKWebView to be returned synchronously from `createWebViewWithConfiguration`, so web-wk creates it right there.
   - web-wk registers the view as a *pending* surface and emits `WebEvent::Opened`.
   - The engine either adopts it (`Effect::AdoptView`) or rejects it (`Effect::RejectView`).
   - This is the one place a view exists before the engine asks for it. The views-agree invariant is extended so pending surfaces count as "not a tab yet".
3. **The pop-up gesture ledger** (inv #9).
   - A script in the isolated world records click and key gestures per tab, with a timestamp, through a script message handler.
   - An `Opened` within 1,000 ms of a gesture, or from a site on the allow list, is adopted.
   - Anything else is rejected and listed beside the tab title, with **Open** and **Always allow** (runtime only; the allow list persists in Settings).
4. **Find** is our own isolated-world script: a TreeWalker text search, the CSS Custom Highlight API, and a returned `{index, total}`. WebKit's `findString` can't give "3 of 17".
5. **Reading mode.**
   - `domain::reader` extracts the article from the page's HTML (taken by an isolated-world eval) into sanitised, escaped HTML.
   - It is shown in a reader tab (`emblem://reader?tab=N`) through a web view created with JavaScript off and a non-persistent store (`Effect::CreateReaderView`).
   - The reader page itself is not an internal GPUI page. It's static HTML in a locked-down view.
6. **Picture in picture.** WebKit's native PiP, enabled via SPI `_setAllowsPictureInPictureMediaPlayback`, requested from the isolated world under a real key gesture (⇧⌘P).
   - Search's "move the whole live view into a floating panel" approach (inv #15) is deferred past P3.
7. **Updater (F15).**
   - It verifies a minisign signature (ed25519) on the feed and on the archive, plus the archive's SHA-256.
   - The update is staged under `<app support>/Updates/` and swapped in on the next launch, by a tiny relaunch helper.
   - The feed URL and public key live in the blueprint. Tests use a throwaway key.
   - **The real key and the feed host are the owner's, and creating them is a human step** (AGENTS.md).
8. **`cargo xtask bundle`.**
   - It builds `dist/Emblem.app` (release, `NSAllowsArbitraryLoadsInWebContent`, a placeholder icon).
   - It signs ad-hoc by default, or with `--identity NAME` for the owner's self-signed identity (design §5 "Signing").
   - `xtask sign-setup` is an owner-run helper that prints the steps. It never touches the keychain by itself.
9. **Order.** P3a is everyday browsing (Tasks 1–11, ending in an automated "daily" acceptance). P3b is reading, hide-anything, PiP, updater, MCP and hardening (Tasks 12–17).

## Review Focus

1. **A page that opens a pop-up in a loop**, e.g. on load. Only gesture-backed ones open; the rest are rejected, their views destroyed, and the blocked list is capped at 20 per tab. Test: Task 3 `popup_flood_rejected_and_capped`.
2. **A download to a name that already exists, or to a path a page chose with `../`.** The file must land in `~/Downloads` under a unique name; Emblem never overwrites and never writes outside the folder. Test: Task 5 `download_name_is_sanitised_and_unique`.
3. **A background tab that shows `alert()` while you're on your bank's tab.** The dialog must wait until its own tab is selected and must name its site. Test: Task 4 `background_dialog_held_until_selected`.
4. **Clear History while pages are still loading in other tabs.** No history row may come back from those in-flight loads, and the store is compacted. Test: Task 6 `clear_history_wins_over_in_flight_visits`.
5. **An update whose signature, hash or version is wrong, or that is older.** It is never installed, and the app keeps working. Test: Task 15 `bad_update_rejected` (table: bad signature, bad hash, older version, wrong host).

---

## File structure (new in P3)

```text
crates/
  emblem-net/src/{lib,purpose,worker,fetch}.rs                         NEW (L5, the only ureq user)
  emblem-domain/src/{internal,bookmarks/{mod,tree,netscape},downloads,icons,popups,dialogs,find,reader,curtain,update}.rs
  emblem-store/src/tables.rs                                           + bookmarks, downloads, icons
  emblem-engine/src/cmds/{internal,popup,dialog,download,history,bookmark,settings,find,reader,curtain,pip,update}.rs
  emblem-web-wk/src/{popup,download,gesture,find,reader_view,pip,curtain}.rs
  emblem-sys-mac/src/{dock,relaunch}.rs
apps/
  emblem/src/net.rs                    the app's emblem-net worker and its WebEvent bridge
  emblem/src/ui/pages/{mod,history,bookmarks,downloads,settings}.rs
  emblem/src/ui/{find_bar,blocked_popups,dialog_banner,bookmarks_bar}.rs
  emblem-mcp/src/main.rs                                                NEW (F13)
xtask/src/{bundle,sign_setup}.rs  xtask/src/bench/daily.rs  xtask/fixtures/{popup,download,dialog,find,article}.html
```

---

## P3a: everyday browsing

### Task 1: Internal pages

**Files:**
- Modify: `crates/emblem-primitives/src/url.rs` (the `emblem` scheme and hosts)
- Create: `crates/emblem-domain/src/internal.rs`
- Modify: `crates/emblem-domain/src/tabs/{mod,lifecycle}.rs` (`Life::Internal`)
- Create: `crates/emblem-engine/src/cmds/internal.rs`
- Create: `apps/emblem/src/ui/pages/mod.rs`
- Modify: `apps/emblem/src/ui/page_slot.rs`

**Interfaces:**
- Produces:
  - `InternalPage::{History, Bookmarks, Downloads, Settings, Reader { tab: TabId }}`, with `InternalPage::from_url(&SiteUrl) -> Option<InternalPage>` and `InternalPage::url(&self) -> SiteUrl`.
  - `Life::Internal`. It has no view, is never slept, and `on_select` returns no Wake.
  - Command `page.open {page: "history"|"bookmarks"|"downloads"|"settings"}` (UI). It selects the existing tab for that page, or opens one after the selected tab.
  - The keymap gains `page.open` bindings: `cmd-y` history, `cmd-shift-j` downloads, `cmd-,` settings, `cmd-alt-b` bookmarks. These pass params; extend the keymap's param convention as `tab.selectIndex` does.
  - App: `PageSlot` draws `ui::pages::view_for(page)` when the selected tab is internal, and hosts no web view.
  - `SessionDoc` round-trips `emblem://` tabs; they restore as `Internal`.

- [ ] **Step 1: Write failing tests:**
  - `emblem_urls_parse_only_known_hosts`
  - `internal_tab_never_gets_a_view` (select, tick and pressure produce no Create, Restore or Destroy)
  - `page_open_reuses_existing_tab`
  - `session_restores_internal_tabs`
  - `probe_shows_internal_tabs_but_page_text_refuses` (`page.text` on an internal tab gives `Unavailable`)
  - the app's `pages_view_for_each_page` (a view constructs for each variant)
- [ ] **Step 2:** Run them. Expected: FAIL.
- [ ] **Step 3:** Implement. Each page is a placeholder view until its own task.
- [ ] **Step 4:** Run `cargo test --workspace && cargo xtask verify`. Expected: PASS.
- [ ] **Step 5: Commit:** `feat: internal pages (emblem://), Life::Internal, page.open`

### Task 2: `emblem-net` and site icons (R2, F1)

**Files:**
- Create: `crates/emblem-net/` (lib, purpose, worker, fetch)
- Create: `crates/emblem-domain/src/icons.rs`
- Modify: store tables (add `icons`)
- Modify: engine `cmds/tab.rs` (web events)
- Create: web-wk `gesture.rs` (the icon-link collector shares its isolated-world script host)
- Create: `apps/emblem/src/net.rs`
- Modify: `apps/emblem/src/ui/tab_row.rs`
- Modify: `xtask/src/layers.rs` (register `emblem-net` as L5; `ureq` is RESTRICTED to it)

**Interfaces:**
- `emblem-net`:
  - `Purpose::{Favicon { page_declared: Vec<SiteUrl> }, Update { feed_host: String }}`
  - `fn allowed(purpose: &Purpose, url: &SiteUrl) -> Result<(), ErrorCode /*EgressDenied*/>`, pure and unit-tested.
  - `NetWorker::spawn(on_done: impl Fn(NetDone) + Send + 'static) -> NetWorker`
  - `NetWorker::fetch(&self, req: NetRequest { id: u64, purpose, url, max_bytes: usize, accept: &'static [&'static str] })`
  - No cookies, an ephemeral agent, an 8 s timeout, and no redirects to another host.
- Domain `icons`:
  - `IconKey` is `scheme://host:port` (fixes Search #413).
  - `fn pick(links: &[IconLink]) -> Option<SiteUrl>`: prefers PNG and apple-touch-icon at 32 px or larger, and falls back to `/favicon.ico`.
  - `fn accept(bytes: &[u8]) -> Option<Png>`: PNG or ICO only, at most 64 KiB, decoded dimensions at most 256. ICO is converted to PNG with the pure `image` crate restricted to the `png` and `ico` features; check deny first.
- New `WebEvent`s:
  - `IconLinks { tab, links: Vec<IconLink> }`, sent at `LoadFinished` by an isolated-world collector;
  - `IconFetched { key: IconKey, png: Option<Vec<u8>> }`, from the app's net bridge.
- New `Effect::FetchIcon { key, url, declared: Vec<SiteUrl> }`. It is emitted only for normal tabs, and only when the key is not already in state.
- New `Event::IconStored { key, png }`, with persistence `Always`; it is only ever emitted for normal tabs.
- `BrowserState.icons: BTreeMap<IconKey, Png>`. It is loaded at start, and the store prunes it to 2,000 entries.
- Tab row: draw the PNG when the tab's key has one, otherwise the letter tile.

- [ ] **Step 1: Write failing tests:**
  - `undeclared_favicon_url_is_egress_denied`
  - `other_purpose_host_denied`
  - `private_tab_never_fetches_icons`
  - `icon_key_includes_port`
  - `oversized_or_svg_icon_rejected`
  - `icon_persisted_and_restored`
  - xtask `layers_rejects_ureq_outside_net`
  - net `fetch_refuses_cross_host_redirect` (local TcpListener)
- [ ] **Step 2:** Run them. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run `cargo test --workspace && cargo xtask verify && cargo deny check licenses bans`. Expected: PASS.
- [ ] **Step 5: Commit:** `feat(net): emblem-net with purpose allow-list (R2); site icons`

### Task 3: Pages that open tabs; pop-up ledger; other apps

**Files:**
- Create: domain `popups.rs`
- Create: engine `cmds/popup.rs`
- Create: web-wk `popup.rs` and `gesture.rs`
- Create: app `ui/blocked_popups.rs`
- Modify: blueprint `Settings` (`popup_sites: BTreeSet<String>`, read tolerantly)

**Interfaces:**
- Web-wk:
  - `createWebViewWithConfiguration…` creates the view with the given configuration, assigns a fresh `SurfaceId`, keeps it *pending*, and emits `WebEvent::Opened { opener: TabId, surface, url: Option<SiteUrl>, gesture: bool }`.
  - `gesture` is true when the isolated-world ledger saw a click or key on the opener within 1,000 ms.
  - `decidePolicyForNavigationAction`:
    - a ⌘-click or middle-click becomes `Opened` with `surface: None` and `gesture: true`;
    - a non-web scheme (mailto, tel, zoom, …) becomes `WebEvent::ExternalScheme { tab, url, gesture }` and the navigation is cancelled.
- New effects:
  - `AdoptView { tab, surface }`: web-wk binds the pending surface to the tab.
  - `RejectView { surface }`: web-wk destroys the pending view.
  - `OpenExternal { url }`: the app opens it via sys-mac `NSWorkspace`.
- Engine `tab.webEvent`:
  - `Opened` with `gesture` set, or with the opener's registrable domain in `settings.popup_sites`:
    - emit `TabOpened` (after the opener, background if ⌘-click), then `AdoptView` (or `CreateView{url}` when `surface` is `None`);
    - the new tab inherits `private` from its opener (Search inv #9: "a peek or link opened from it shares that store").
  - Otherwise: `RejectView`, and push `BlockedPopup { url }` onto the opener's runtime `Tab.blocked`. The list is capped at 20, not persisted, and cleared on navigation.
  - `ExternalScheme`:
    - mailto and tel with `gesture` set → `OpenExternal`;
    - any other scheme → a held confirmation (Task 4's dialog machinery);
    - without a gesture → dropped.
- Commands (UI):
  - `popup.open { tab, index }` opens a blocked pop-up;
  - `popup.allowSite { tab }` adds the opener's registrable domain to `popup_sites`. It's refused from a private tab (R4), and the event is persistent.

- [ ] **Step 1: Write failing tests:**
  - `blank_target_with_gesture_opens_tab_adopting_view`
  - `popup_without_gesture_rejected_and_listed`
  - `popup_flood_rejected_and_capped` (Review Focus 1)
  - `allowed_site_opens_without_gesture`
  - `opened_from_private_tab_is_private`
  - `mailto_with_gesture_opens_external`
  - `unknown_scheme_needs_confirmation`
  - extend `views_agree` so pending surfaces never count as tab views and every pending surface is adopted or rejected
  - web-wk WindowServer `window_open_with_click_is_adopted` and `window_open_on_load_is_rejected` (fixture `popup.html`)
- [ ] **Step 2:** Run them. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run the tests and the WindowServer suite. Expected: PASS.
- [ ] **Step 5: Commit:** `feat: pages open tabs; pop-up gesture ledger; other apps (inv #9)`

### Task 4: Held dialogs, sign-in prompts, certificate warnings (adapter checklist)

**Files:**
- Create: domain `dialogs.rs`
- Create: engine `cmds/dialog.rs`
- Modify: web-wk `dialog.rs`
- Create: app `ui/dialog_banner.rs`

**Interfaces:**
- Web-wk no longer shows `NSAlert` by itself. Every page dialog becomes `WebEvent::Dialog { tab, id: DialogId, kind: DialogKind, origin: SiteUrl }`.
  - `DialogKind` covers: Alert, Confirm, Prompt with a default, BasicAuth with a realm, CertError with a summary, and External with a URL.
  - Web-wk keeps the completion handler keyed by `DialogId`.
- `Effect::AnswerDialog { id, answer: DialogAnswer }`. Web-wk calls the handler exactly once.
  - If the tab closes or crashes, web-wk answers with a cancel itself.
- Engine:
  - Dialogs queue on their tab (runtime `Tab.dialogs`, at most 5; extras are auto-cancelled). Only the selected tab's first dialog is shown.
  - Commands (UI): `dialog.answer { id, answer }`.
  - The `window.probe` script view lists dialog kinds, but can't answer them unless the world is a test world: test-world-only `dialog.answerForTest`.
- App: a sheet-like banner drawn by GPUI over the page slot, naming the dialog's site (registrable domain).
  - BasicAuth has fields for user and password, and the password is never logged.
  - CertError offers **Go back** and **Visit anyway (this site)**.
- Cert rules (inv §5):
  - Errors are excused silently only for `localhost`, `127.0.0.0/8` and `::1`.
  - Otherwise show the warning. A per-site bypass is runtime-only, kept for the session, and never persisted.

- [ ] **Step 1: Write failing tests:**
  - `background_dialog_held_until_selected` (Review Focus 3)
  - `dialog_answered_once_on_close`
  - `dialog_queue_capped`
  - `localhost_cert_error_excused`
  - `cert_bypass_not_persisted`
  - `script_cannot_answer_dialogs_on_real_world`
  - WindowServer `alert_in_background_tab_waits`
- [ ] **Step 2:** Run them. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run them again. Expected: PASS.
- [ ] **Step 5: Commit:** `feat: held dialogs, basic auth, certificate warnings`

### Task 5: Downloads (F8)

**Files:**
- Create: domain `downloads.rs`
- Modify: store (`downloads` table)
- Create: engine `cmds/download.rs`
- Create: web-wk `download.rs`
- Create: sys-mac `dock.rs` (Dock badge and progress)
- Create: app `ui/pages/downloads.rs`

**Interfaces:**
- Web-wk:
  - A navigation response the page can't show, or a navigation action marked as a download, becomes a `WKDownload`.
  - Its delegate's `decideDestinationUsingResponse…` asks the engine synchronously through a pure policy fn passed in at construction: `fn(&DownloadRequest) -> PathBuf` (`domain::downloads::destination`).
  - It emits `WebEvent::DownloadStarted { tab, id, url, name, path }`, `DownloadProgress { id, done, total }`, `DownloadFinished { id }` and `DownloadFailed { id, resumable: bool }`.
  - Progress is pulled by web-wk only while `Effect::WatchDownloads { on: bool }` is on.
- Domain:
  - `destination(dir, suggested_name) -> PathBuf`: strips any path, `..`, leading dots, control characters and length over 200, and picks a unique name with `name (2).ext`. Pure and table-tested.
  - `Downloads` list model with `DownloadEntry { name, from, path, at, state }`.
  - Private downloads are never added to the persisted list. They show in the page only while running, marked "private".
- Commands:
  - `download.pause`, `download.resume` and `download.cancel` (UI). Resume data is kept in web-wk memory only.
  - `download.reveal { id }` (UI) → `Effect::RevealInFinder`.
  - `download.remove { id }` removes the row.
  - `download.clear`.
- The downloads page lists the rows and, while it's on screen, runs `WatchDownloads{on:true}` so progress shows. The Dock shows a progress badge while any download runs.

- [ ] **Step 1: Write failing tests:**
  - `download_name_is_sanitised_and_unique` (Review Focus 2)
  - `private_download_never_persisted`
  - `progress_only_watched_while_page_visible`
  - `pause_resume_cancel_states`
  - `downloads_table_prunes_to_1000`
  - WindowServer `download_fixture_file_lands_in_dir` (temp downloads dir injected for test worlds)
- [ ] **Step 2:** Run them. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run them again. Expected: PASS.
- [ ] **Step 5: Commit:** `feat: downloads (F8)`

### Task 6: History page and Clear History (F8)

**Files:**
- Create: engine `cmds/history.rs`
- Modify: store `writer.rs` (`WriterMsg::ClearHistory`)
- Create: app `ui/pages/history.rs`

**Interfaces:**
- Commands (UI):
  - `history.search { text }` (Query): matches through `address::rank`'s fuzzy scorer, grouped by day.
  - `history.remove { key }`.
  - `history.clear { range: "hour"|"day"|"all" }`.
- New events `HistoryRemoved { key }` and `HistoryCleared { since: Millis }` (persistence `Always`).
- `Record::VisitRemoved { key }` and `Record::HistoryCleared { since }`. The writer applies them in order with visits. `HistoryCleared` also deletes the matching `quarantine` rows, then `compact()`s.
- Clear wins over in-flight loads. After `HistoryCleared { since }`, `Visited` events with `at < clear_time` are ignored until a new commit arrives. Use the `cleared_at` mark in state.
- Clearing "all" also removes icons for sites no longer in history, and clears the download list's `from` addresses (inv #19).
- The page has a search field, rows grouped by day, a remove button on hover, and "Clear…" with the three ranges.

- [ ] **Step 1: Write failing tests:**
  - `clear_history_wins_over_in_flight_visits` (Review Focus 4)
  - `clear_compacts_and_drops_quarantine`
  - `remove_one_row_persists`
  - `search_groups_by_day`
  - `clear_all_drops_orphan_icons`
- [ ] **Step 2:** Run them. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run them again. Expected: PASS.
- [ ] **Step 5: Commit:** `feat: history page, clear history with compaction`

### Task 7: Bookmarks (F8, inv #18)

**Files:**
- Create: domain `bookmarks/{mod,tree,netscape}.rs`
- Modify: store (`bookmarks` table)
- Create: engine `cmds/bookmark.rs`
- Create: app `ui/pages/bookmarks.rs` and `ui/bookmarks_bar.rs`

**Interfaces:**
- `BookmarkTree`: folders and links, ids `BookmarkId(u64)`, a root "Bookmarks" and a "Bar" folder.
  - Methods: `add`, `move_to`, `rename`, `remove`, `find(text)`.
  - `netscape::import(&str) -> Result<Vec<Node>, ImportError>` and `netscape::export(&BookmarkTree) -> String`. Pure, escaping-safe, round-trip tested.
- Commands:
  - `bookmark.add { tab? }` (UI, ⇧⌘B): adds the selected tab; refused from a private tab (R4).
  - `bookmark.move`, `bookmark.rename`, `bookmark.remove`, `bookmark.newFolder` (UI).
  - `bookmark.import { html }` and `bookmark.export` (UI). The app does the file pickers through `NSOpenPanel`/`NSSavePanel` in sys-mac.
- `field.suggest` also ranks bookmarks: extend `rank` with a bookmark source.
- The bookmarks bar is behind the `bookmarks_bar` flag (off by default) and shows the "Bar" folder under the field.

- [ ] **Step 1: Write failing tests:**
  - `bookmark_from_private_tab_refused`
  - `netscape_round_trip`
  - `netscape_import_escapes_script`
  - `move_into_own_descendant_refused`
  - `suggest_includes_bookmarks`
  - `bar_hidden_unless_flag`
- [ ] **Step 2:** Run them. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run them again. Expected: PASS.
- [ ] **Step 5: Commit:** `feat: bookmarks, import/export, bar behind a flag`

### Task 8: Settings page (F11, R6)

**Files:**
- Modify: blueprint `settings.rs` (field metadata)
- Create: engine `cmds/settings.rs`
- Create: app `ui/pages/settings.rs`

**Interfaces:**
- `Settings::fields() -> &'static [FieldMeta { key, section, label, kind: Bool|Choice(&[..])|Duration|HostSet }]`. Every serialised field has exactly one entry; a test ties them together.
- `Flags::fields()` works the same way, so every flag gets a switch (R6). The commands-complete gate checks that every flag has a `FieldMeta`.
- Command `settings.set { key, value }` (UI only) validates against the field's kind and emits `SettingsChanged`. Unknown key or bad value → `BadParams`.
- The page has sections (General, Tabs, Privacy, Search, Advanced), a search box over labels, and a switch or picker per field.
  - The script-socket switch shows a warning line: "lets programs on this Mac drive Emblem".

- [ ] **Step 1: Write failing tests:**
  - `every_setting_has_field_meta`
  - `every_flag_has_a_switch` (the gate)
  - `settings_set_validates_kind`
  - `settings_set_script_surface_denied`
  - `settings_page_search_filters_labels` (app)
- [ ] **Step 2:** Run them. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run `cargo test --workspace && cargo xtask verify`. Expected: PASS.
- [ ] **Step 5: Commit:** `feat: settings page generated from the schema (F11, R6)`

### Task 9: Find on page (F9)

**Files:**
- Create: domain `find.rs` (the query normaliser)
- Create: engine `cmds/find.rs`
- Create: web-wk `find.rs`
- Create: app `ui/find_bar.rs`

**Interfaces:**
- `page.find { id, query, case: bool, word: bool, step: "next"|"prev"|"start" }` (UI, SCRIPT) → `Pending`.
  - It emits `Effect::Find { tab, query, case, word, step, reply }` plus a 5,000 ms Timer.
  - The reply is `{ index, total }`.
- `page.findEnd { id }` clears the highlights.
- Web-wk runs an isolated-world script. It walks text nodes (open shadow roots included) and highlights with `CSS.highlights`; the current match gets a second highlight. It scrolls the current match into view and keeps the result per tab. The page can't see the query (inv #16).
- Find bar (⌘F): a text field showing "3 of 17", with case and whole-word toggles. Enter/⇧Enter move next/prev, and Esc closes.

- [ ] **Step 1: Write failing tests:**
  - `find_counts_and_steps` (WindowServer, fixture `find.html` with 17 matches)
  - `find_isolated_from_page` (the page overrides `RegExp` and the `TreeWalker` prototype; the count is unchanged)
  - `find_on_internal_tab_unavailable`
  - `find_times_out`
- [ ] **Step 2:** Run them. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run them again. Expected: PASS.
- [ ] **Step 5: Commit:** `feat: find on page with "N of M"`

### Task 10: Installable app bundle

**Files:**
- Create: `xtask/src/bundle.rs` and `xtask/src/sign_setup.rs`
- Create: `assets/Emblem.icns` (placeholder emblem, generated from a simple vector by a script)
- Modify: `README.md` (install section)

**Interfaces:**
- `cargo xtask bundle [--identity NAME] [--out dist]` builds release with `-p emblem` only (never the `bench-seed` feature) and writes `dist/Emblem.app`. The Info.plist is the bench's, plus `CFBundleIconFile` and `NSAllowsArbitraryLoadsInWebContent`.
  - It signs with `codesign --force --deep --sign -`, or `--sign NAME` when `--identity` is given.
  - It verifies with `codesign --verify` and asserts the bundle size ≤ `app_size_mb`, recording the size.
- `cargo xtask sign-setup` only prints the owner steps to create a local self-signed code-signing identity in Keychain Access. It runs nothing.
- An `emblem` binary running from `/Applications/Emblem.app` resolves `World::Real`. This is already true; add a test with an injected path.

- [ ] **Step 1: Write failing tests:**
  - `bundle_plist_has_web_content_ats_and_icon`
  - `bundle_build_excludes_bench_seed` (`cargo tree -e features -p emblem` has no `bench-seed`)
  - `bundle_size_checked`
- [ ] **Step 2:** Run them. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run `cargo xtask bundle`. Expected: `dist/Emblem.app` exists, `codesign --verify` passes, and the size is recorded.
- [ ] **Step 5: Commit:** `feat(xtask): installable Emblem.app bundle`

### Task 11: P3a acceptance (`cargo xtask bench daily`)

**Files:**
- Create: `xtask/src/bench/daily.rs`
- Create: fixtures `popup.html`, `download.html`, `dialog.html`, `find.html`, `article.html`

**Interfaces:**
- `cargo xtask bench daily` runs a fresh test world and these checks, all through the script socket and test-world-only commands:
  1. a `target=_blank` link clicked (via `raw` eval of `.click()` in the isolated world, which counts as a gesture through the ledger's test hook) opens a tab, and an on-load `window.open` is blocked and listed;
  2. a fixture download lands in the injected downloads dir under a unique name and is listed;
  3. a background `alert()` is held, then shown when the tab is selected;
  4. find returns `{index: 1, total: 17}`, then `{2, 17}`;
  5. a bookmark of a fixture page appears in `field.suggest`;
  6. history search finds the visited fixture, and `history.clear all` empties it after a reload;
  7. `settings.set` of the search engine persists across a relaunch;
  8. the tab row has an icon for the fixture site (icon served by the fixture server, declared by the page);
  9. P2's `demo-local` still passes its 6 checks (re-run), with no regression of the P2 numbers by more than 5%.
- It writes `target/bench/daily.json` and exits 1 on any failure.

- [ ] **Step 1: Write failing unit tests:** `daily_report_shape`, `fixtures_served`.
- [ ] **Step 2:** Run them. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run `cargo xtask bench daily`. Expected: all 9 checks PASS.
- [ ] **Step 5: Commit, plus devlog:** `feat(xtask): P3a daily acceptance`. Devlog `log/devlog/YYYY-MM-DD-p3a.md` gives the numbers and says "ready for the owner's week of use".

---

## P3b: reading, hide-anything, video, updates, hardening

### Task 12: Reading mode (F9, inv #13)

**Files:**
- Create: domain `reader.rs`
- Create: engine `cmds/reader.rs`
- Create: web-wk `reader_view.rs`
- Create: fixture `article.html`

**Interfaces:**
- `reader::extract(html: &str, base: &SiteUrl) -> Option<Article { title, byline, blocks: Vec<Block> }>`.
  - It uses "most prose, fewest links" scoring (inv #13), with an HTML parser (`html5ever` or `scraper`; check deny).
  - `reader::render(&Article, theme) -> String` emits fully escaped HTML from a fixed template. No page markup passes through except text and `img src` (http and https only).
- `reader.toggle { id }` (UI, ⇧⌘R):
  1. evaluates `document.documentElement.outerHTML` in the isolated world;
  2. then opens or closes a reader tab `emblem://reader?tab=N` after the source tab.
- `Effect::CreateReaderView { tab, html }`: web-wk creates a view with JavaScript off, a non-persistent store, and the content rules applied, then calls `loadHTMLString(html, baseURL: source)`.

- [ ] **Step 1: Write failing tests:**
  - `extracts_article_from_fixture`
  - `render_escapes_everything`
  - `reader_view_has_js_off` (WindowServer: `typeof window` eval refused or blocked)
  - `no_article_gives_unavailable`
- [ ] **Step 2:** Run them. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run them again. Expected: PASS.
- [ ] **Step 5: Commit:** `feat: reading mode`

### Task 13: Hide anything ("Curtain", F7, inv #12)

**Files:**
- Create: domain `curtain.rs`
- Modify: store (a new `curtain` table, one row per host)
- Create: engine `cmds/curtain.rs`
- Create: web-wk `curtain.rs`

**Interfaces:**
- `Curtain { by_host: BTreeMap<String, Vec<HiddenRule { selector, label, at }>> }`, at most 200 rules per host.
  - Selectors are validated as plain CSS selectors: no `{`, `}`, `;`, `@`, or `url(`.
- Record `CurtainHost { host, rules }`, persisted for normal tabs only.
- Web-wk injects a stylesheet at document start, from `user_scripts_at_start`, in the isolated world, for the tab's host.
- `curtain.pick { id }` (UI, ⇧⌘H) starts an isolated-world element picker:
  - hover outlines the element;
  - a click returns a stable selector (id, then classes, then an `nth-of-type` path);
  - Esc cancels.
- `curtain.list` (UI, ⇧⌘U) shows a page listing the rules; hovering a rule outlines the element.
- `curtain.remove { host, index }`.

- [ ] **Step 1: Write failing tests:**
  - `selector_validation_rejects_injection`
  - `hidden_before_first_paint` (WindowServer: an element hidden at load never has a layout box; check via isolated eval at `DOMContentLoaded`)
  - `private_tab_rules_not_persisted`
  - `rules_capped_per_host`
- [ ] **Step 2:** Run them. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run them again. Expected: PASS.
- [ ] **Step 5: Commit:** `feat: hide anything (Curtain)`

### Task 14: Picture in picture (F9)

**Files:**
- Create: web-wk `pip.rs`
- Create: engine `cmds/pip.rs`
- Modify: blueprint (the `float_on_leave` flag)

**Interfaces:**
- `pip.toggle { id }` (UI, ⇧⌘P) emits `Effect::PictureInPicture { tab }`. Web-wk enables `_setAllowsPictureInPictureMediaPlayback` (SPI, in `spi.rs`, checked with `respondsToSelector`). Then, in the isolated world under the key event's gesture, it picks the largest playing `<video>` and calls `requestPictureInPicture()`.
- With `float_on_leave` on, switching away from a tab that is playing a video starts PiP on that video.
- Capability `pip`. When it's false, the command is `Unavailable`.

- [ ] **Step 1: Write failing tests:**
  - `pip_unavailable_without_capability`
  - `float_on_leave_off_by_default`
  - WindowServer `pip_starts_for_playing_video` (fixture with a looping silent video). Mark `#[ignore]` if headless PiP can't be observed, and state that.
- [ ] **Step 2:** Run them. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run them again. Expected: PASS.
- [ ] **Step 5: Commit:** `feat: picture in picture`

### Task 15: Updater (F15)

**Files:**
- Create: domain `update.rs`
- Create: engine `cmds/update.rs`
- Modify: `emblem-net` (`Purpose::Update`)
- Create: sys-mac `relaunch.rs`
- Modify: blueprint (`feed_url`, `update_key`, the `auto_update` flag)

**Interfaces:**
- Feed: `appcast.json`, `{ version, build, url, sha256, min_os, notes }`, plus `appcast.json.minisig`.
- `update::check(feed_bytes, sig, key, current) -> Result<Option<Offer>, UpdateError::{BadSignature, Older, Malformed, WrongHost}>`. Pure, using `minisign-verify`.
- `update.check` runs daily: a GPUI timer of 24 h, plus one check 60 s after launch. The command is INTERNAL; there's also a UI "Check now". It fetches with `Purpose::Update`.
- An `Offer` is shown in Settings as "Version X is ready". With the `auto_update` flag on, or on the user's Install click:
  1. download the archive;
  2. verify SHA-256 and the archive's `.minisig`;
  3. unzip to `<app support>/Updates/<build>/Emblem.app`;
  4. stage it.
- On the next launch, if a staged update exists and verifies again, `relaunch.rs` copies it over the running bundle's path (only if writable), then relaunches. It never restarts by itself mid-session.
- The blueprint ships a placeholder `feed_url` (empty means updates are off), and `update_key` is empty until the owner provides one.

- [ ] **Step 1: Write failing tests:**
  - `bad_update_rejected`, as a table (Review Focus 5): bad signature, bad hash, older version, wrong host;
  - `good_update_staged` (local TcpListener feed, throwaway key generated in the test);
  - `no_feed_means_no_requests`;
  - `staged_update_reverified_before_swap`.
- [ ] **Step 2:** Run them. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run them again. Expected: PASS.
- [ ] **Step 5: Commit:** `feat: signed updater (F15)`

### Task 16: Script surface hardening and `emblem-mcp` (F13)

**Files:**
- Modify: `apps/emblem/src/script.rs` and `apps/emblem-bench/src/main.rs`
- Create: `apps/emblem-mcp/`
- Modify: engine `cmds/tab.rs` (visible strip for `tab.move`)

**Interfaces (P2's deferred items, per the final review's SHOULD list):**
- Socket fallback: when `$TMPDIR` is unset, use `confstr(_CS_DARWIN_USER_TEMP_DIR)`. It's called via `nix` or `libc` in sys-mac (FFI goes there) and exposed as `emblem_sys_mac::user_temp_dir()`. Refuse any fallback folder not owned by us with mode 0700.
- Client side: `emblem-bench`'s `Conn::open` checks the server's uid with `getpeereid`.
- Caps:
  - at most 16 connections, otherwise the connection is refused with `busy`;
  - at most 256 parked requests, otherwise `busy`.
- Replies are pushed straight to the router: `AppHost` calls a router callback instead of the ring, so a reply can't be evicted before it's delivered.
- When a connection closes, its parked requests are dropped.
- On a real world, script `tab.move` indexes `visible_strip`. Tab ids stay sequential; document the remaining hint.
- `emblem-mcp`: an MCP server (stdio) over the same socket protocol, for agents in test worlds only. It refuses a real world. Tools:
  - `open_tab`, `navigate`, `read_page` (`page.text`), `wait_for` (`tab.wait`);
  - `screenshot`, `list_tabs` (probe), `find`, `close_tab`.

  Write the JSON-RPC 2.0 over stdio by hand. No MCP SDK dependency unless deny passes and it's small.

- [ ] **Step 1: Write failing tests:**
  - `fallback_dir_must_be_ours_0700`
  - `client_refuses_foreign_server_uid`
  - `connection_cap_busy`
  - `parked_cap_busy`
  - `reply_never_evicted`
  - `closed_connection_drops_parked`
  - `script_move_uses_visible_strip`
  - `mcp_refuses_real_world`
  - `mcp_tools_list_and_call` (stdio round trip against a fake socket)
- [ ] **Step 2:** Run them. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run them again. Expected: PASS.
- [ ] **Step 5: Commit:** `feat: script hardening; emblem-mcp`

### Task 17: Hardening carry-over and P3 close-out

**Files:** As each item requires. Add a devlog `log/devlog/YYYY-MM-DD-p3.md`.

**Items** (the final review's SHOULD list and the deferred minors still open):
- **xtask gates:**
  - aliased and qualified `RcBlock` forms in the guard rule;
  - `tokio-util`, `hyper-util` and `gpui-*` prefix rows in RESTRICTED;
  - a check that every member uses `[lints] workspace = true` or is one of the two unsafe crates;
  - a `forbidden_std` scan over `crates/emblem-engine/src/cmds/**`.
- **Notices:** licence texts in `THIRD_PARTY_NOTICES.md` (generated with full texts), plus the PSL's MPL-2.0 notice.
- **Shield:** the pause pattern must not match `paused.com:x@other.com`. Add a `^https?://` userinfo-free variant, using WebKit's regex subset. Add a test.
- **Domain:**
  - `clean_link` must not leave `?&a=1`;
  - `History::record` keeps `max(last, at)`;
  - a tab cut from the top 7 suggestions no longer hides its history entry.
- **Web-wk:** `Navigate` after a refused `RestoreView` on a selected sleeping tab no longer loads the old URL first (fold the navigate URL into the fallback `CreateView`).
- **Bench:**
  - add the hidden-window variant of check 3 to `demo-local`;
  - add a WebKit-store positive control to check 5;
  - give the bench bundle its own id, `app.emblem.Emblem.bench`, so it shares no caches with a real install (update R9 text in AGENTS.md accordingly; don't edit the ADR).
- **Field:**
  - grapheme-cluster caret moves and deletes (`unicode-segmentation`);
  - shift-selection and word moves;
  - mouse-chosen Edit menu items act on the field;
  - the placeholder stays visible while focused and empty.

- [ ] **Step 1:** Write a failing test per item, named after the item.
- [ ] **Step 2:** Run them. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run `scripts/ci-local.sh`, `cargo xtask bench daily` and `cargo xtask bench demo-local`. Expected: ci-local and daily pass. demo-local has no regression of more than 5% (its two known budget results stand until the owner decides).
- [ ] **Step 5: Commit, plus devlog:** `chore: P3 hardening carry-over; P3 close-out`. The devlog lists what landed, the numbers, every `[decided-by-agent]` ruling, the gate files touched, anything Heli blocked, and "Still open".
