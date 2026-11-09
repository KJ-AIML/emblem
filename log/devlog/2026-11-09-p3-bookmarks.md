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
  - The document is flat (one row per node, parents first) so reading and writing never recurse. Reading is strict about structure (a cycle, a repeated id, a missing root or Bar, a counter behind an id, a node past the limits, another version: the store sets the document aside) and, since fix round 1, forgiving about rows (a long title is cut, an address is parsed again, a link that cannot be mended is dropped alone, and the original is kept in quarantine).
  - `netscape::import(&str) -> Result<Vec<Node>, ImportError>`, `import_report` (also counts skipped links), `export(&BookmarkTree) -> String`. Iterative and bounded: a file over 4 MiB is `TooLarge`; more than 20,000 nodes `TooManyNodes`; folders more than 30 deep `TooDeep`. A tag that never ends is the end of the file, so no input is scanned twice. A `<script>` or `<style>` element's text is dropped; entities are decoded, so a title is text and is never read as markup again. Export escapes `& < > " '` in every title and address and marks the Bar `PERSONAL_TOOLBAR_FOLDER`.
  - `address::rank(query, history, open, bookmarks, now)` and `Suggestion::Bookmark {url, title}`. A bookmark scores fuzzy x 1.5 (open tab 2.0), keeps the better of its own and its visits' score, and hides the history entry for the same page; an open tab hides the bookmark. So a page in all three is shown as the tab, then the bookmark, then history, once. Cap 8 kept.
  - `Event::BookmarksChanged(Box<BookmarkTree>)` (the whole tree as it will be; `Always`, no tab) and `BrowserState.bookmarks` / `bookmarks_rev`.
- **`emblem-store`:** `Record::Bookmarks(BookmarkTree)`, table `bookmarks` (key `current`), `Store::load_bookmarks` (and `load_bookmarks_report`, fix round 1). Coalesced by the writer (latest wins). Cap 4 MiB: an unreadable or oversized document is moved to `bookmarks.unreadable-<ms>` and the load answers an empty tree; a write over 4 MiB is `TooLarge` (the writer drops that record, the rest of the window is written). `quarantine::load_current` takes the cap. `clear_history` never touches `bookmarks` or `bookmarks.*` quarantine rows (they are not history).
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
- **Strict reading, not repair** (changed in fix round 1: structure stays strict, rows are mended, see below).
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

## Fix round 1 (review of Task 7)

Committed as `fix: bookmarks survive restart (title cut, repairing reader, validate-before-emit), visible notices`.

### Critical: a blank title with a long address made the whole document unreadable on the next launch

- **Cause.** A link with no title is called by its address. `add` (`tree.rs`), `rename` and `add_nodes` used `url.as_str().to_owned()` as the fallback, never cut to `MAX_TITLE_CHARS` (300), while the reader rejected any title over 300. An address of up to 2,048 bytes therefore wrote a document that `from_rows` and `validate` refused at the next start: `Err("a title is too long")`, and every bookmark went to quarantine.
- **Layer 1, the fallback is cut** at the three sites (`link_title`: `clean_title` of the address). RED: with the fallback uncut, `blank_title_long_url_survives_restart` (domain and store) fail with `left: Err("a title is too long") right: Ok(())`.
- **Layer 2, the writer side.** `keep()` (the one place a bookmarks command emits) calls `BookmarkTree::validate()` before the event, and `validate` now also holds links to the reader's rule (a web page, no credentials, at most 2,048 bytes). A tree that would be invalid is `Unavailable` and never reaches the state or the store. Test `keep_refuses_invalid_document` (a unit test of `cmds/bookmark.rs`; it makes the invalid tree with `BookmarkTree::set_title_for_test`, a seam behind the new `test-seams` feature of `emblem-domain` that only the engine's dev-dependencies turn on). RED: with the check out, the test panics on the `unwrap_err`.
- **Layer 3, the reader mends rows, not the document** (`BookmarkTree::from_json_report(&[u8]) -> Result<(BookmarkTree, Repairs), String>`; `from_json` and serde's `Deserialize` use it and drop the account).
  - A title over 300 is cut. An address is read as text, cut to 2,048 bytes on a character, parsed again, and made a bookmark's (`bookmark_url`: web page, no credentials); the re-parse is taken, not rejected, when it differs from what was stored.
  - A link whose address cannot be mended (not a URL, `javascript:`, `data:`, `file:`, `emblem:`) is dropped, alone.
  - Structure is still strict (another version, a cycle, a repeated id, a parent that is not a folder before its child, a missing root or Bar, a counter behind an id, a node past the limits): the whole document is set aside as before (`bookmarks.unreadable-<ms>`).
  - `Store::load_bookmarks_report -> BookmarksLoad {tree, outcome: Clean | Repaired | SetAside}` (`load_bookmarks` is the same without the account). When the reader mended or dropped anything, the original bytes go to quarantine as `bookmarks.repaired-<ms>` (a second one in the same millisecond gets `-2`) and the row is rewritten with the mended document in the same transaction, so the next launch reads it clean and no second copy is made. A clear of the history never takes `bookmarks.repaired-*` (a unit test says so).
  - Tests: `reader_repairs_long_title_instead_of_losing_the_document` (domain, with the probe's document: a title of 427 characters; and store: both bookmarks kept, the title cut, the original in quarantine, the row mended and read clean the second time), `reader_drops_only_the_bad_row` (domain and store: `javascript:`, `data:`, `file:`, `emblem:`, `::::` and `""` dropped, the rest and their ids kept, the counter not moved back, the original with the bookmarklet in quarantine only), `reader_mends_addresses_it_can_and_says_so`, `a_document_with_a_broken_structure_is_still_set_aside_whole`, `a_second_repair_in_one_millisecond_does_not_overwrite_the_first_copy`, `blank_title_long_url_survives_restart` (domain: `add`, `rename`, `add_nodes`, `validate`, a JSON round trip with nothing to mend; store: a real write, the file opened again, `Clean`, equal tree, nothing in quarantine).
  - `emblem-primitives`: `parsing_what_parsing_wrote_changes_nothing`, the table test for `SiteUrl` (25 rows: an IDN host, in Unicode and as punycode, explicit and default ports, IPv6, userinfo, fragments, upper-case scheme and host, percent-encoding, spaces and braces, a bad escape, a trailing dot, dot segments, `about:`, `file:`, `emblem:`). All pass: `parse(parse(x).as_str()) == parse(x)`, so a mended document is a fixed point.

### Important: a refused or failed command was invisible; a read-only run was silent

- **The notice bar** (`ui/notice.rs`, `Browser::{notice, show_notice, dismiss_notice}`): one line under the address field, a **×** button, taken down after 5 seconds (15 for what is said at launch) by one GPUI timer held in `Browser::notice_timer`, which exists only while a notice does (a new notice replaces and so cancels it; a serial keeps a late timer from taking down a newer notice). Measured in a test world: the notice was on screen, gone after its hold, and the process sat at 0.0 % CPU.
- **What says what** (pure, `notice::for_result(command, &Result<Value, EngineError>)`, unit tested): only commands the window ran (`Browser::ui`; never internal, script or timer calls). `bookmark.add` says "Bookmarked" or "Already bookmarked", and on a refusal "Can't bookmark this page: <short reason>." (the reasons are the command's own messages, now short and readable: "nothing from this tab is kept", "it is an Emblem page", "the tab has no page yet", "only web pages (http or https) can be bookmarked"). The other `bookmark.*` commands say "Can't change your bookmarks: ..." only when they fail. An import says what it found, or why it was refused. Every other command's error is worded from its `ErrorCode` alone (`notice::generic`), never from the developer message. `field.suggest` and `history.search` (a query on each keystroke) stay silent. Export's "Bookmarks exported." and a file that could not be read or saved come from the page.
- **Launch** (`notice::startup(read_only, bookmarks_outcome)`): "Your saved <tabs, settings, bookmarks> couldn't be read. Changes this session won't be saved." when `load_session`, `load_settings` or `load_bookmarks` returned `Err`; "Some bookmarks were repaired. A copy of the original was kept." when the reader mended a document; and, for a document set aside whole, "Your saved bookmarks couldn't be read, so Emblem started without them. A copy of the file was kept." `[decided-by-agent]`: the last one is not in the ruling's wording because nothing was repaired. The wiring test `bookmarks_read_error_never_overwritten` also checks the launch notice. Seen in a test world with a seeded document (a 427-character title and a `javascript:` row): the notice, both bookmarks, the long title cut, the bookmarklet gone, and `bookmarks.repaired-<ms>` holding the original in the file.

### Minor

- `import_note(&Result<Value, EngineError>)` has a sentence for each way an import is refused: not a bookmarks file, only links that cannot be bookmarks, over 4 MiB, over 20,000 nodes, folders more than 30 deep, the bookmarks full (20,000), the document that would pass 4 MiB. The test `each_reason_an_import_is_refused_has_its_own_sentence` runs the real command for each, so a message that changes stops being understood there. The page's own note line is gone (the notice bar carries it).
- The rename and new-folder fields have one subscription each (`rename_sub`, `folder_sub`), dropped when the field is (`end_rename`, `end_new_folder`, `stop_asking`): they no longer pile up in `_subscriptions`.

### Still open (added)

- **The tree is cloned several times per command** (the command clones it to change it, the event carries it, `apply` clones it into the state, the record clones it again). A few milliseconds at 20,000 nodes; deferred (review item 6).
- **The notice bar shows one notice at a time.** A second notice replaces the first, so two things said at nearly the same time lose the first (the launch notice is one text for that reason).
- **A launch notice that says changes will not be saved goes after 15 s**, though the run stays read-only. There is no lasting mark of a read-only run.
- The click on **×**, a notice from a real ⇧⌘B on a private tab, and the 5-second hold of an ordinary notice were not driven in a screenshot (no input injection); the launch notice and its timed removal were seen.
