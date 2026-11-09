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
- **Cancel leaves the partial file**, if WebKit wrote one, where it was. Nothing deletes it.
- **A download from a page that was never adopted** (a pending pop-up) is listed as private, and the engine never hears its tab.
- **Drive-by downloads.** A page can start a download without a gesture: a `location =` to an attachment. There is no prompt or gesture check yet.
- **`destination` and the write are not atomic.** A file that appears between the check and WebKit's write makes WebKit fail the download (`DownloadFailed`). It is never retried.
- Items carried over from `2026-11-08-p3-dialogs.md` still stand.
