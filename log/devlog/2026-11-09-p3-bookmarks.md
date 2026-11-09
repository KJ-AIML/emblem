# 2026-11-09: Bookmarks, import and export, the bar behind a flag (P3 Task 7, F8)

P3 Task 7. A tree of folders and links (⇧⌘B adds the selected tab, ⌥⌘B shows `emblem://bookmarks`), a Netscape file in and out, `field.suggest` that ranks bookmarks, and a bookmarks bar under the field that is drawn only while the `bookmarks_bar` flag is on (default off, R6; the Settings switch is Task 8's).

## What landed

- **`emblem-primitives`:** `BookmarkId(u64)` (a typed id like the others; `IdGen` does not make it, the tree does).
- **`emblem-domain`, `bookmarks/{mod,tree,netscape}.rs`:**
  - `BookmarkTree`: nodes in a map by id, a folder lists its children's ids in order. Always a root "Bookmarks" (`BookmarkTree::ROOT`, id 1) and a "Bar" in it (`BAR`, id 2); neither can be renamed, moved or removed (`Protected`). The id counter lives in the tree and in the document, so ids never change and are never reused.
  - Methods: `add`, `new_folder`, `move_to(id, parent, index?)`, `rename`, `remove`, `add_nodes` (graft a forest), `find(text)`, `links()`, `folders()`, `nodes(folder)`, `children`, `depth`, `get`, `encoded_len`, `validate`, `from_json`.
  - Limits: 20,000 nodes (root and Bar count); no node deeper than 32 (root is 0); title 300 characters (clean: control characters and blank runs become one space); address 2,048 bytes; document 4 MiB.
  - Only `http` and `https` pages (`bookmark_url`). `javascript:`, `data:`, `file:`, `about:` and `emblem:` are refused however they arrive. The address is kept without credentials.
  - `add` of a page already in that folder returns the existing id (`Added {id, created: false}`). `move_to` into itself or a descendant is `IntoItself`, past the depth limit `TooDeep`. `BookmarkError::code()` maps to `NotFound`, `Unavailable` (full) or `BadParams`.
  - The document is flat (one row per node, parents first) so reading and writing never recurse. Reading is strict: a cycle, a repeated id, a missing root or Bar, a link that is not a web page kept as bookmarks keep it, a title over 300, a counter behind an id, a node past the limits, or another version is an error (the store sets the document aside).
  - `netscape::import(&str) -> Result<Vec<Node>, ImportError>`, `import_report` (also counts skipped links), `export(&BookmarkTree) -> String`. Iterative and bounded: a file over 4 MiB is `TooLarge`; more than 20,000 nodes `TooManyNodes`; folders more than 30 deep `TooDeep`. A tag that never ends is the end of the file, so no input is scanned twice. A `<script>` or `<style>` element's text is dropped; entities are decoded, so a title is text and is never read as markup again. Export escapes `& < > " '` in every title and address and marks the Bar `PERSONAL_TOOLBAR_FOLDER`.
  - `address::rank(query, history, open, bookmarks, now)` and `Suggestion::Bookmark {url, title}`. A bookmark scores fuzzy x 1.5 (open tab 2.0), keeps the better of its own and its visits' score, and hides the history entry for the same page; an open tab hides the bookmark. So a page in all three is shown as the tab, then the bookmark, then history, once. Cap 8 kept.
  - `Event::BookmarksChanged(Box<BookmarkTree>)` (the whole tree as it will be; `Always`, no tab) and `BrowserState.bookmarks` / `bookmarks_rev`.
- **`emblem-store`:** `Record::Bookmarks(BookmarkTree)`, table `bookmarks` (key `current`), `Store::load_bookmarks`. Coalesced by the writer (latest wins). Cap 4 MiB: an unreadable or oversized document is moved to `bookmarks.unreadable-<ms>` and the load answers an empty tree; a write over 4 MiB is `TooLarge` (the writer drops that record, the rest of the window is written). `quarantine::load_current` takes the cap. `clear_history` never touches `bookmarks` or `bookmarks.*` quarantine rows (they are not history).
- **`emblem-engine`, `cmds/bookmark.rs`**, all UI only (a script, even in a test world, gets `SurfaceDenied`):
  - `bookmark.add {tab?}` -> `{id, created}`: the selected tab by default; `Unavailable` for a private or bench tab (R4), an internal page, a blank tab and anything that is not a web page; the title is the tab's or its address; the Bar if the flag is on, else the root.
  - `bookmark.newFolder {title, parent?}` -> `{id}`, `bookmark.move {id, parent, index?}`, `bookmark.rename {id, title}`, `bookmark.remove {id}` -> `{removed}`.
  - `bookmark.import {html}` -> `{added, skipped, folder}`: the file goes into a new folder "Imported" in the root; a file with nothing to import is `BadParams`; one that does not fit what the tree has room for is `Unavailable`.
  - `bookmark.export {}` (a Query) -> `{html}`. No I/O in the engine.
  - Every change goes through `keep`: one `BookmarksChanged`, and `Unavailable` if the document would pass 4 MiB (the store would set it aside), so memory never holds what the disk cannot.
  - `field.suggest` ranks bookmarks (`SuggestionLine::Bookmark {url, title}`).
- **`emblem-blueprint`:** `⇧⌘B` is `bookmark.add`; `⌥⌘B` is still `page.open bookmarks`.
- **`emblem-sys-mac`, `panels.rs`:** `open_text_file(message, max_bytes, done)` and `save_text_file(message, name, text, done)` over `NSOpenPanel` and `NSSavePanel`, shown without blocking (`beginWithCompletionHandler`); the completion block goes through `trampoline::guard`; off the main thread `done` hears `OffMainThread`. `read_text_limited` reads at most `max_bytes + 1`. No `unsafe` was needed (objc2's methods are safe), so no `allow` and no SAFETY lines.
- **`apps/emblem`:**
  - `RecordKind::Bookmarks`, `ProfileReads::load_bookmarks`, `Profile`/`Loaded.bookmarks`: a *store error* reading the bookmarks makes the kind read-only for the run, like the session and the settings (I2), so the empty tree never overwrites them.
  - `ui/pages/bookmarks.rs`: the tree with folders that fold, a click opens (`tab.navigate`, or `tab.new` from an internal tab), **Rename**, **Move to…** (a list of the folders the row may go into), **Remove** (a folder with things in it asks first), **New folder**, **Import…**, **Export…**, a search over `find`. At most 500 rows drawn.
  - `ui/bookmarks_bar.rs`: under the toolbar only while `Settings.flags.bookmarks_bar` is on; the Bar's links and folders, what does not fit behind **More**, a folder or More opens as a second strip in the layout (a menu over the page would be covered by the web view). A click navigates the selected tab.
  - Menu: Bookmarks > Add Bookmark (⇧⌘B).

## Tests

- RED first, in this order: compile errors in `emblem-domain` and `emblem-engine` tests (no `bookmarks` module, `BookmarkId`, `Record::Bookmarks`, `BrowserState::bookmarks`), and the keymap tests by assertion (`left: 24 right: 25`, `left: [] right: ["cmd-shift-b"]`).
- The brief's six: `bookmark_from_private_tab_refused`, `netscape_round_trip`, `netscape_import_escapes_script`, `move_into_own_descendant_refused`, `suggest_includes_bookmarks`, `bar_hidden_unless_flag`. Also `clear_history_keeps_bookmarks` (store, with the quarantine rows; engine; state), `bookmark_from_bench_tab_refused`, `duplicate_add_returns_existing`, `import_drops_javascript_links`, `bookmarks_read_error_never_overwritten`.
- Mutation checks (the guard taken out, RED, put back): the private/bench guard in `bookmark.add` (both refusal tests fail), the descendant check in `move_to` (`left: Ok(()) right: Err(IntoItself)`), the read-only mark in `load_parts` (`left: {} right: {Bookmarks}`), and `visible` forced on (`bar_hidden_unless_flag` fails).
- Also: a hostile file (100,000 nested lists, anonymous or with folders; a 1 MB title; tags that never close; 50,000 unmatched quotes), the node cap on import and in the tree, the depth cap on add, move and graft, a document that would pass 4 MiB refused by the command, the strict reader (12 broken documents), a 300-step random mix of operations with `validate` after each, the store's oversized and unreadable documents, the writer's coalescing and its drop of a record over the cap, and `rank` with bookmarks (once-shown, tab > bookmark > history, cap 8).
- `rank_perf` now ranks over 10,000 history entries and 20,000 bookmarks: worst query 100 ms in the debug build (bound 200 ms), 7 ms in release. The slowest debug query was 25 ms before the bookmarks.
- `cargo xtask verify`: 1,027 tests, `commands-complete ok (54 commands)`. `scripts/ci-local.sh`: ok (fmt, clippy, verify, deny, notices; the `demo-local` step is skipped without `EMBLEM_CI_UI=1`). The WindowServer suites were not run: no web-wk or sys-mac window code changed.

## [decided-by-agent] calls

- **Credentials are not kept.** A bookmark of `https://user:pw@host/` is stored as `https://host/`, as the history does; the document would otherwise write a password to disk and into an export. A stored document that has them is unreadable.
- **`field.suggest` offers bookmarks to a script only in a test world.** The `bookmark.*` commands are UI only, and a script could otherwise read the person's bookmarks by typing letters. The window always sees them (a private tab makes no difference). The history is still offered to a script, as before.
- **An import goes into a new folder, "Imported"**, never merged into what the person has. It also keeps a file's own Bar from meeting this one's. Import reads at most 30 nested folders so that it always fits under that folder.
- **Whole-tree events.** Each command clones the tree, changes it and emits it (`BookmarksChanged`); the record is the same document. A few milliseconds at 20,000 nodes, and one event per change instead of seven granular ones that apply would have had to repeat.
- **`Suggestion::Bookmark` has no `inline` flag.** Inline completion stays with history pages (the window does not use it yet).
- **A page in two folders is one suggestion** (the first made).
- **Strict reading, not repair.** A document that breaks a rule is set aside whole; nothing is half-used or silently fixed.
- **The bar's overflow is a strip in the layout**, not a menu, because a menu over a page is covered by the web view.

## Still open

- **Visual check.** One look at the page and the bar in a test world (`screencapture -l` of Emblem's window): the tree, indentation, the bar with a long title cut and a folder, the hover buttons on a row. Not driven (no input injection): Rename, Move to…, Remove's question, New folder, the More strip, the file panels, and a click on a bar item. The fold and bullet marks are small and faint.
- **No drag and drop** (optional in the brief); Move to… is the way.
- **Rename/New folder fields** take the keyboard with `window.focus` only; not tried by hand.
- **The bar's strip** stays open if the person changes tab; it closes on a click or on the same button.
- **A `bookmark.add` for a page open in a private tab is refused**, with no hint of why in the UI (the command's error is only logged).
- **`find` lowercases each node's text on every search** (20,000 small allocations), cached per (revision, text) by the page.
- **Settings switch for the bar** is Task 8's: until then the flag can only be set in the stored settings.
- A test world folder `Emblem (t7vis)` was left under `~/Library/Application Support` (the look above, seeded with a throwaway program that is not in the tree); it is a test world, nothing real.
- Items carried over from `2026-11-09-p3-history.md`, `2026-11-09-p3-downloads.md` and `2026-11-08-p3-dialogs.md` still stand.
