# 2026-12-21: Windows downloads from a new window (#115, #84)

Branch `fix/win-popup-downloads` (from `main` 42dbbb7). Not pushed. Needs the Windows PC for a
live check (see the end).

## Cause
A download that starts in a page-opened window lives on that window's WebView2. Emblem closed
that WebView2 while the download was still running:
- **The window was adopted as a tab, then closed.** With a gesture, the engine adopts the pending
  view at once (`Opened` -> `AdoptView`). When the window only downloads, its page (or Chromium)
  closes it (`window.close()` -> `CloseRequested`). The engine closes a tab a page opened, so
  `forget_view` -> `View::destroy` -> `ICoreWebView2Controller::Close`. WebView2 interrupts the
  downloads of a WebView it shuts down (the spec's "User shut down the WebView" interrupt reason).
  Chromium has already created the file, so a 0-byte installer is left (#115). A small file can
  finish on disk before the close, but its `StateChanged` never arrives, so the row stays
  "Downloading 91 of 91 bytes" (#84).
- **The window was never adopted.** When it expired (`PENDING_TTL`), was rejected, had its renderer
  crash under it, or was closed by its page while still pending, `Downloads::view_rejected`
  cancelled its downloads and dropped their held events. A pending view its page closed
  (graveyard) was destroyed without telling `Downloads` at all, so its held events stayed held
  forever: no row, as in the 0.1.3 report on #84.
- An interrupt with reason "cancelled" that did not come from the person (`cancel` drops the item
  first) only dropped the item. No event went out, so the row never ended.

**Where the code differs from the brief.** The brief said a download-only window "is never adopted,
so it expires or is rejected". In the code a gesture-opened window is adopted right away. The
common path is the first one above (adopted, then closed). The brief's path is real too, but rarer.
The fix covers both.

## Fix
- **Pure decisions** in `emblem_domain::downloads::keep`, tested on the Mac: `orphan_split`,
  `take_held`, `keep_view` / `keeper_done` (`MAX_KEEPERS = 8`), `finish_outcome`, `placeholders`.
- **No view that owns a download is closed** (`WvEngine::dispose`). This covers a tab closed, a view
  replaced, a pending view rejected, expired or closed by its page, and a tab put to sleep. While
  `Downloads::live_on(surface) > 0` (running, paused, failed and resumable), the view goes through
  `View::begin_retiring`: hidden, controller invisible, no events, its questions answered. It is
  then kept in `WvEngine::keepers`. `sweep_keepers` (on `apply`, no timers) destroys a kept view
  once its downloads have ended. Past 8 kept views, the new view's downloads are reported
  `DownloadFailed` and cancelled (placeholders removed), and the view is destroyed.
- **A pending view that goes hands its downloads to its opener** (`Downloads::orphaned`, replacing
  `view_rejected`). Placed downloads are rebound to `Pending.opener`, and their held events are
  replayed in order under it, as `adopted` does. A download still asking is cancelled.
  `Popups::{take, drop_of, prune}` now return `Gone { surface, opener, view }` and no longer
  destroy anything themselves. The graveyard keeps the opener. A renderer crash inside the
  WebView2 callback buries the opener's pending views (`bury_of`), and the next `apply` hands
  them over.
- **Ended badly, cleaned up.** These now emit `DownloadFailed { resumable: false }` and remove the
  placeholders (`fail_and_clean`):
  - a cancel that did not come from the person;
  - a non-resumable failure;
  - a `COMPLETED` with 0 bytes when `TotalBytesToReceive > 0`.
  
  The placeholders are Emblem's path (and its `.crdownload`) via the existing `remove_partial`.
  WebView2's first `ResultFilePath` (now kept on the item as `original`) is removed too, only if it
  differs, sits directly in the folder, is a regular file (`symlink_metadata`) and has 0 bytes. A
  cancel by the person, and a download refused at its question, use the same rule.
- Unchanged: the trust and confirmation rules, the per-view caps, R4 (a download of an unknown
  tab is taken as private by the engine; the opener shares the popup's `private`), and
  pause/resume/cancel by the person.

## [decided-by-agent] calls
- **Closing a WebView2 stops its downloads: keep the view.** The WebView2 download spec lists
  "User shut down the WebView" as an interrupt reason, and #84's evidence agrees. So keepers are
  required, not just a precaution.
- **Keepers apply to every view, not only pop-ups.** A tab closed or put to sleep with a running
  download would leave the same 0-byte file. A sleeping tab with a live download is kept hidden
  and gets no scroll capture.
- **The tab of an adopted-then-closed pop-up stays as it was.** Only pending (never adopted) views
  rebind to the opener. Rows of a closed tab still update, because the engine handles download
  events "whatever the tab is now".
- **At the keeper cap, the new view's downloads fail visibly.** No older keeper is evicted, and
  no row is left looking like it runs.
- **A download asking in a pending window is cancelled, not re-asked on the opener** (brief item
  2). In the code such a download cannot ask at all. `on_starting` cancels an untrusted download
  of a view with no tab before any question (and before Emblem picks a path). The first
  navigation of a gesture-opened pop-up is trusted, so a download-only window never asks.
  `orphan_split` still cancels any `Asking` item, to be safe.
- **Keepers are swept on `apply`, not on a download's last event**, to keep the zero-timer rule. A
  finished keeper waits for the next effect, which the app sends often.
- **Logic lives in `emblem-domain`**: the whole of `emblem-web-wv2` is `cfg(windows)`. No new
  `cfg`, so `parity-sites.txt` is unchanged.

## Not done / follow-ups
- **macOS parity.** `emblem-web-wk::download::view_rejected` also cancels a rejected pending view's
  downloads. WebKit's `WKDownload` may outlive its view, so the Mac may not lose the file. Needs a
  look before closing #84's Mac question.
- After a browser-process exit, the downloads of a kept view never end, so up to 8 dead keepers
  can stay until quit. The old code had the same gap for tab views.
- The Edge download flyout seen on 0.1.3 (#84) is not explained by this change.

## Gates (Mac)
- `cargo fmt --all --check`: clean.
- `cargo clippy --workspace --all-targets --locked -- -D warnings`: clean.
- `cargo clippy --target x86_64-pc-windows-msvc -p emblem-web-wv2 --all-targets -- -D warnings`:
  clean.
- `cargo test -p emblem-domain downloads::keep`: 5 passed.
- `cargo xtask verify`: OK. 3323 tests passed, 0 failed; gates layers, never-abort, parity
  (263 OS branches in 33 files, unchanged), purity, unsafe, tests, commands-complete (151).

## Needs the Windows PC
1. `cargo test -p emblem-web-wv2 --test wv2 -- --ignored popup_download`
   (about 90 s; `/dl/big` is 8 MiB over about 40 s):
   - A: a gesture-opened window downloads and is never adopted. It expires after 30 s. The download
     must show `DownloadStarted` under the opener, finish, and have all 8 MiB.
   - B: the window is adopted as a tab, and the tab closes right after the download starts. The
     download must still finish with all 8 MiB.
   - Also run the existing `downloads_*` and `popup_*` cases.
2. By hand: in Emblem, open https://www.unrealengine.com/download and download the Epic Games
   Launcher. The row must reach Done. The `.exe` must be full size and run. No 0-byte twin may be
   left in Downloads, and no Edge flyout may appear.
3. #84's repro: a `target="_blank"` link to a small file must show Done.
