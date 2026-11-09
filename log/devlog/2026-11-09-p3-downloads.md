# 2026-11-09: Downloads (P3 Task 5, F8)

P3 Task 5. A response the page cannot show, a `Content-Disposition: attachment`, an `<a download>` and the test-only `download.startForTest` now become a `WKDownload`. Each one lands in the downloads folder under a clean, unique name and is listed on the downloads page (⇧⌘J). From there it can be paused, resumed, cancelled, shown in the Finder or removed. The Dock shows a badge and a bar while downloads run. Progress is read only while the page is on screen. With nothing running there is no timer.

## What landed

- **`emblem-primitives`:** `DownloadId`. web-wk makes these ids, starting from the first id the app hands it: one past the largest id in the store.
- **`emblem-domain` `downloads` (new):**
  - Constants: `DOWNLOAD_CAP = 1_000`, `MAX_NAME_BYTES = 200`, `FALLBACK_NAME = "download"`, `MAX_COPIES = 9_999`.
  - `sanitize(suggested)`:
    - keeps only the part after the last `/` or `\`;
    - drops `:`, control characters and bidi controls (U+200E/F, U+202A–E, U+2066–9), then trims blanks and leading dots;
    - cuts to 200 bytes on a character boundary, keeping an extension of up to 16 bytes;
    - an empty result becomes `download`.
  - `destination(dir, suggested, exists)`: the sanitised name, or `name (2).ext` … `name (9999).ext`. Pure: the caller passes the `exists` probe. The copy number counts inside the 200 bytes.
  - `disposition_filename(header)`: reads `filename*=UTF-8''…` (percent-decoded) first, then `filename="…"` or `filename=…`, with quoted `;` and backslash escapes.
  - `DownloadState`: `running`, `paused`, `finished`, `failed {resumable}`, `cancelled`.
  - `DownloadEntry {name, from, path, at, state, done, total, private}`.
  - `Downloads {entries, written}` with `restored`, `newest_first`, `running`, `progress`, `forget_origins` (for Task 6's Clear History), `next_id`, and `prune`.
- **Domain events:**
  - `DownloadStarted {tab, id, entry}` takes its persistence from the tab.
  - `DownloadProgress` is `Never`.
  - `DownloadChanged {id, state}` and `DownloadRemoved {id}` are `Always` only for an id in `Downloads::written`.
  - A private entry leaves the list when it finishes, fails or is cancelled.
  - The list lives in `BrowserState.downloads`.
- **`emblem-store`:**
  - New table `downloads`. Its key is the id written as 20 digits.
  - `Record::Download {id, entry: Option<DownloadEntry>}`. `None` removes the row.
  - The writer coalesces records per id.
  - `Store::load_downloads(clock)` follows the icons pattern:
    - a row whose key or value is bad is deleted;
    - a row over 64 KiB goes to the quarantine under `download.oversized-<millis>`;
    - the table is pruned to 1,000 rows, oldest first.
  - `private_urls_never_on_disk` now includes a normal, a private (marker) and a bench download.
- **`emblem-engine`:**
  - New web events: `DownloadStarted {tab, id, url, name, path}`, `DownloadProgress {id, done, total}`, `DownloadFinished {id}`, `DownloadFailed {id, resumable}`.
  - New effects: `WatchDownloads {on}`, `StartDownload {tab, url}`, `PauseDownload`, `ResumeDownload`, `CancelDownload {id}`, `RevealInFinder {path}`.
  - `cmds/download.rs` (new):
    - `download.pause`, `resume`, `cancel`, `reveal`, `remove` and `clear` are UI only;
    - `download.startForTest {id, url}` is SCRIPT, test worlds only, and listed in HELP;
    - `on_event` handles download events before the internal-tab check.
  - A download from a tab the state does not know is treated as private.
  - `Engine::commit` sends `WatchDownloads` itself whenever the call changed whether the selected tab is `emblem://downloads`.
  - `window.probe` gains `downloads: [{id, name, state}]`, newest first. A real world hides private downloads.
  - `StartDownload` on an internal tab is refused by the R1 backstop.
- **`emblem-web-wk`:**
  - `download.rs` (new) holds `Downloads`, `DownloadDelegate` (guarded), `DownloadSetup {dir, first_id}` and `Watch`.
  - `WkEngine::new` takes a `DownloadSetup`.
  - `decideDestination…` answers synchronously with `destination` and a `symlink_metadata` probe. It uses the server's own `Content-Disposition` name: WebKit's `suggestedFilename` had already turned `../../x.bin` into `_.._x.bin`, as measured.
  - `delegates.rs` adds three things:
    - `decidePolicyForNavigationResponse`: for the main frame, `!canShowMIMEType` or an attachment gives `.download`;
    - `shouldPerformDownload` gives `.download`;
    - both `didBecomeDownload` methods hand the download over. A response's load ends there (`Loads::became_download` sends one `LoadFinished`, and the nav is marked dead).
  - Pause calls `cancel:` with a resume-data handler. The resume data is kept in memory only.
  - Resume calls `resumeDownloadFromResumeData:` on the tab's view. If the tab is gone, it uses a hidden `WKWebView` on the download's data store.
  - The progress `NSTimer` (2 Hz) exists only while watching and while a download runs.
  - New diagnostics: `download_polling()`, `download_polls()`, `downloads_dir()`.
- **`emblem-sys-mac`:**
  - `dock.rs` (new): `Dock::show(running, fraction)` sets the badge to the count and draws a bar over the icon. It redraws only when the count or the whole percent changes.
  - `reveal_in_finder(path)` uses `activateFileViewerSelectingURLs`.
- **App:**
  - The downloads folder is `~/Downloads` in the real world and `<profile>/Downloads` in a test world (`wiring::downloads_dir`).
  - The app loads the stored downloads and passes `next_id` to `WkEngine`.
  - `AppWeb` intercepts `RevealInFinder`. A test world only logs it.
  - `settle` updates the Dock from the state.
  - `ui/pages/downloads.rs` (new) draws the rows (name, site, size, state, "Private"), the buttons each state allows, and **Clear list**.

## Numbers

- Engine `tests/cmds.rs`: 123 tests (6 new).
- Domain: 266 unit tests (new: `destination_table`, `download_name_is_sanitised_and_unique`, `disposition_filenames` and 5 more).
- Store: 68 unit tests. New: `downloads_table_prunes_to_1000`, `load_downloads_drops_bad_rows_and_quarantines_oversized_ones`, `a_download_row_is_written_replaced_and_removed`.
- web-wk: 41 unit tests. New: `no_timer_when_idle`, `attachment_dispositions`, `a_load_that_becomes_a_download_ends_once`, `only_a_main_frame_response_becomes_a_download`.
- WindowServer suite: 32 of 32 tests, 143 checks. New:
  - `download_fixture_file_lands_in_dir`: `x.bin`, then `x (2).bin`, and nothing outside the folder;
  - `navigation_that_becomes_download_ends_its_load`: exactly one `LoadFinished`, and no commit;
  - `download_progress_pause_resume`: no timer until watched, progress at 2 Hz, then pause, resume, and the whole 640 KiB file.
- `scripts/ci-local.sh` exits 0 with 904 `ok` lines (868 before).

## `[decided-by-agent]`

- **`Record::Download {id, entry: Option<…>}`.** `None` deletes the row, so `remove` and `clear` go through the same per-id coalescing in the writer.
- **`Downloads::written` only grows during a run**, so a removal is still written after its entry has left the state.
- **Progress is never written.** The row is written at each change of state, and `Finished` sets `done = total`.
- **The engine sends `WatchDownloads` itself**, after any call that changes whether the downloads page is the selected tab. That covers selection, close, `page.open` and navigation without each command doing it.
- **The server's `Content-Disposition` name wins over WebKit's `suggestedFilename`.** WebKit had already mangled the name, so `../../x.bin` would land as `_.._x.bin`.
- **`:` is removed, not replaced.** `a:b` becomes `ab`.
- **Only a main-frame response becomes a download.** A sub-frame that cannot show its response just fails, so an ad frame cannot start downloads that way. `<a download>` works from any frame.
- **A download from an unknown tab is private**: a pending pop-up view (tab 0), or a tab that closed first.
- **`download.remove` of a live download cancels it first.** `download.clear` removes finished, failed and cancelled rows. Neither deletes a file.
- **A test world never shows the Finder.** `RevealInFinder` is logged, as `OpenExternal` is (R9).
- **The Dock redraws only on a change of the count or of the whole percent.** No timer.
- **A stored row that was running or paused loads as `failed {resumable: false}`**: its resume data was in memory only.

## Still open

- **Visual check.** The downloads page and the Dock tile were not checked in a screenshot. The pure parts (`rows`, `size_text`, `DockLook`) have unit tests.
- **Resuming in a hidden view** (the tab closed while paused) has no live test. Only resuming in the tab's own view is covered (`download_progress_pause_resume`).
- **`destination` and the write are not atomic.** A file that appears between the check and WebKit's write makes WebKit fail the download (`DownloadFailed`). It is never retried.
- Items carried over from `2026-11-08-p3-dialogs.md` still stand.

## Fixed in review round 1

These bullets of the first "Still open" list are no longer true. Each was fixed in the review round below.

- **"Cancel leaves the partial file"**: Cancel now deletes it (`download::remove_partial`, item (b)).
- **"A download from a page that was never adopted is listed as private"**: its events wait in a per-view queue and go out under the tab on `AdoptView`; a rejected view's downloads are cancelled (item 3).
- **"No prompt or gesture check" for a drive-by download**: a download a page starts without a gesture asks first, `DialogKind::Download` (item (a)).

## Review round 1

The controller's rulings, all applied in `fix: download name hardening, concurrent names, pop-up downloads, gestureless prompt, cancel cleanup, quarantine`.

- **(a) A download a page starts without a gesture asks first.**
  - New `DialogKind::Download {site, name}`, wire name `"download"`. It goes through the Task 4 desk, and WebKit's destination handler is held as a `dialog::Once` (`Handler::Download`).
  - **Download** places the file. **Cancel**, a dropped dialog, a navigation or the view going all answer nil, so WebKit cancels the download.
  - **Download** also lets that site download without asking for the rest of the run, per `(private, site)`, in two places:
    - the engine: `Event::DownloadSiteAllowed`, `BrowserState::download_allow`, never written; `on_dialog` accepts at once for an allowed site;
    - the desk: `download_allowed`.
  - These count as the person's own and ask nothing:
    - a load the engine started (`Loads::engine_load`: `requested`, kept through redirects, lost when the page starts its own navigation);
    - a main-frame navigation after a gesture on the page (`nav_gesture`, carried through redirects);
    - `<a download>` with a recent gesture;
    - the first navigation of a window a click opened;
    - `download.startForTest`.
  - The question names the page the view last committed, not where the navigation was going.
- **(b) Cancel deletes the partial file** (`download::remove_partial`):
  - only the item's own `path`;
  - only when it sits directly in the folder (`domain::downloads::is_direct_child`: exactly one plain component, never `.` or `..`);
  - only when `lstat` says it is a regular file, so a link is never followed or removed;
  - for a running or a paused download.
- **1. `sanitize`:** the trim loops until nothing changes, and `.` and `..` become `download`. The table gains `". .bashrc"`, `" . . .ssh"`, `". ."`, `". .."`, `"x/. .."` and `"."`, and checks containment with `components()`. RED: `". .bashrc"` gave `.bashrc`.
- **2. Two downloads of one name at once:** the probe also counts every path of a download web-wk still holds. RED: `["x.bin", "x.bin"]`, and only 1 of the 2 finished.
- **3. A pop-up's download:**
  - Its events wait in a per-view queue that outlives the download, so one that is over before adoption is not lost. They go out under the tab on `AdoptView` (`Downloads::adopted`).
  - A rejected view's downloads are cancelled.
  - A window whose only navigation became a download sends `CloseRequested`, so its blank tab closes.
  - RED: no `DownloadStarted` at all (it finished while pending, and its held events went with the dropped item).
- **4. The live pause/resume test** now requires the resume data and a whole file.
- **Minors:**
  - **Reveal** applies the same containment rule plus a regular-file check (`app::may_reveal`).
  - **web-wk drops an item** once it is finished, failed with no resume data, or cancelled (`downloads_held()`).
  - **`download.remove` of a resumable failed row** sends `CancelDownload`, which drops its resume data. The file stays.
  - **Pause races.** A cancel before the pause's handler wins. The resume data is kept until WebKit hands the resumed download back, so a pause in between keeps it.
  - `[decided-by-agent]` A download paused while its resume was in flight is stopped again, but the data its quick stop gives is ignored: measured, a resume from it lost 64 KiB. The original data is kept instead, and the next resume gives the whole file.
  - **Row caps.** `on_event` cuts the name to 1,024 bytes and the path to 4,096, and drops a `from` over 8 KiB. `ProfileTx::put` refuses a download row over 64 KiB (`TooLarge`).
  - **A downloads folder that cannot be made** gives `DownloadStarted`, then `DownloadFailed`.
- **Quarantine, checked first.** WebKit sets `com.apple.quarantine` itself (`0083;<hex time>;;`). web-wk sets `0081;<hex time>;Emblem;<UUID>` only when it is missing (`download::quarantine`: `getxattr`/`setxattr` with `XATTR_NOFOLLOW`, UUID from `arc4random_buf`). Its unit test checks the format.
- **Totals:**
  - engine `cmds`: 126 tests;
  - WindowServer: 37 of 37 tests, 166 checks. New: `download_cancel_removes_partial_file`, `concurrent_same_name_downloads`, `popup_download_lands_under_its_tab`, `gestureless_download_asks_first`, `pause_races_keep_or_drop_resume_data`, plus a quarantine check in `download_fixture_file_lands_in_dir`;
  - `scripts/ci-local.sh` exits 0 with 914 `ok` lines.

### Still open (added)

- **Visual check.** The download question banner was not checked in a screenshot. Only the `look` unit test covers it.
- **A gesture spends nothing here.** A download after a click checks the ledger with `recent`, not `take`. So one click can both open a pop-up and allow a download within the gesture window.
- **The quarantine attribute is set, but the download is not registered** in the LaunchServices quarantine database (`LSQuarantineEvent`). Task 10 adds `LSFileQuarantineEnabled`.

## Review round 2 (applied in P3 Task 6, `2026-11-09-p3-history.md`)

- **A window's first navigation only.** `first_of_popup()` is no longer a download trust source. The opener's gesture, checked when the window is made, vouches for the window's *first* main-frame navigation and no later one (`Delegate::opening_navigation`, `opener_gesture`). A script that later sends a blank window, or one whose first page failed to load, to a file now asks (`blank_popup_delayed_download_asks`; RED: a window whose first page had failed downloaded without a question).
- **`Downloads::view_rejected`** now also runs when a pending view goes with its opener or waits past `PENDING_TTL` (`Popups::drop_of`, `prune`), as its doc says (`pending_popup_download_dies_with_its_opener`; RED: the download stayed held).
- A download that asks in a window no page has committed does not close the tab (closing it would answer the question); only a trusted one does.
