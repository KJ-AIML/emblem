# 2026-11-30 — P7 W4 (`win/w4-downloads`): WebView2 downloads and Windows taskbar progress (#24 part 1)

## What landed
Implemented end-to-end file downloads on Windows (`#24` part 1, branched cleanly from `origin/main` `9c74e28`) touching **only Windows-only L5 crates** (`crates/emblem-web-wv2` and `crates/emblem-sys-win`) — **zero shared Rust files, zero gate files, zero `Cargo.lock` changes**:

1. **`crates/emblem-web-wv2/src/download.rs` (new):**
   - Handles `ICoreWebView2_4::add_DownloadStarting`, immediately setting `Handled = true` so Edge's built-in download UI never appears.
   - Chooses collision-free paths directly inside `downloads_dir` via `emblem_domain::downloads::destination` against both disk (`symlink_metadata`) and active downloads' reserved paths, preferring server `Content-Disposition` filename before WebView2's default `ResultFilePath` basename or `FALLBACK_NAME`.
   - Enforces per-view download caps (`MAX_HELD_PER_VIEW = 16` live, `MAX_KEPT_PER_VIEW = 64` paused/failed-resumable).
   - Implements `TrustTracker`: trusted downloads (`Effect::StartDownload`, engine `Navigate`/`Reload` including redirects, gesture-backed `Effect::GestureForTest`, first navigation of a gesture-opened popup, or an already-accepted `(private, site)`) save immediately; unprompted script drive-by downloads defer via `ICoreWebView2Deferral` and emit `WebEvent::Dialog { kind: DialogKind::Download }`.
   - Event-driven progress via `BytesReceivedChanged` + `StateChanged` (zero polling timer, 0% idle CPU): emits `WebEvent::DownloadProgress` only while `Effect::WatchDownloads { on: true }` holds and bytes changed (plus one final progress emit right before `DownloadFinished` so completed rows display final size).
   - Native `PauseDownload` / `ResumeDownload` / `CancelDownload` via `ICoreWebView2DownloadOperation::{Pause, Resume, Cancel}`, `WebEngine::seed_download_ids`, pending popup download buffering/adopt/reject, `EraseStore` cancellation for downloads belonging to an erased profile, and safe `remove_partial` (direct regular `<path>` and `<path>.crdownload` only, never following symlinks).
2. **`crates/emblem-web-wv2/src/dialog.rs`:**
   - Added `Handler::Download` (completes held `DownloadStarting` deferral once, cancelling safely on drop), `Desk::hold_download`, and R4 privacy-partitioned `Desk::download_allowed(private, site)`.
3. **`crates/emblem-web-wv2/src/view.rs`, `nav.rs`, `popup.rs`, `lib.rs`:**
   - Wired `DownloadStarting`, `StartDownload`, `WatchDownloads`, `PauseDownload`, `ResumeDownload`, `CancelDownload`, `seed_download_ids`, `EraseStore` cancellation, and popup rejection cleanup.
   - Real WebView2 158 findings fixed during live testing:
     - `NavigationStartingEventArgs::IsUserInitiated` is `true` even for programmatic `location.href` drive-by scripts on WebView2, so `TrustTracker` deliberately does not rely on it.
     - Converting a navigation into a download emits `NavigationCompleted(IsSuccess = false, WebErrorStatus = COREWEBVIEW2_WEB_ERROR_STATUS_CONNECTION_ABORTED (9))` (`net::ERR_ABORTED`), so `nav::load_failure` maps `CONNECTION_ABORTED` to `None` alongside `OPERATION_CANCELED` (suppressing bogus `LoadFailed` notices while keeping `UNKNOWN`/`CANNOT_CONNECT`/`CONNECTION_RESET`/`DISCONNECTED`/`TIMEOUT`/`HOST_NAME_NOT_RESOLVED` intact).
     - `PermissionRequested` allows `COREWEBVIEW2_PERMISSION_KIND_MULTIPLE_AUTOMATIC_DOWNLOADS` so Emblem's own `DialogKind::Download` and 16-per-view cap govern multi-downloads instead of Chromium silently swallowing a page's second download; every other permission stays denied (R6).
4. **`crates/emblem-sys-win/src/dock.rs`, `host_view.rs`, `Cargo.toml`:**
   - Wired `ITaskbarList3::SetProgressState` / `SetProgressValue` (`TBPF_NOPROGRESS`, `TBPF_INDETERMINATE`, `TBPF_NORMAL`) in `Dock::show` using the main `HWND` registered by `HostView::attach` (zero shared-file signature changes). Explorer reveal (`reveal_in_finder`) was already wired via `explorer.exe /select,"<path>"`.
5. **Tests:**
   - 7 new unit tests across `download.rs`, `dialog.rs`, `nav.rs`, and `dock.rs`.
   - 3 new live WebView2 integration tests in `crates/emblem-web-wv2/tests/wv2.rs` (54 new live checks covering trusted downloads, filename collision, `Content-Disposition` traversal sanitization, `seed_download_ids`, untrusted `DialogKind::Download` cancel/accept/site-allow/R4 privacy partition, gesture-backed `<a download>`, live `DownloadProgress`, HTTP 206 Range `Pause`/`Resume`, `Cancel` partial cleanup, and `EraseStore` cancellation).

## Verification & numbers
- Live WebView2 integration suite (`cargo test -p emblem-web-wv2 --test wv2 --locked -- --ignored`): **16 passed, 0 failed** (54 new download checks + 113 existing = **167 checks passed, 0 failed**).
- `scripts\ci-local.ps1`: `ci-local: ok` (**2,722 passed, 0 failed, 18 ignored** across 53 suites; `layers ok`, `never-abort ok`, `purity ok`, `unsafe ok`, `bans ok, licenses ok`).

## `[decided-by-agent]`
- Allowed `COREWEBVIEW2_PERMISSION_KIND_MULTIPLE_AUTOMATIC_DOWNLOADS` in `PermissionRequested` because Emblem enforces its own `DialogKind::Download` prompt and `MAX_HELD_PER_VIEW` (16) cap inside `DownloadStarting`; denying it in Chromium silently broke subsequent downloads on the same page.
- Registered the main `HWND` via `HostView::attach` in `emblem-sys-win::dock` so `ITaskbarList3` taskbar progress works cleanly without modifying `apps/emblem`'s `Dock::show` signature (keeping shared-code diff at zero).

## Still open
- Remaining W4 (#24) items on Windows: print, save PDF, DevTools, reader view, pause media, reload from origin, share, save dialogs.
- Windows default browser registration & single-instance URL/file launch handoff (next PR).
- W3 Shield (#23), W5 passwords (#25), W6 part 2 updater (#26), W1b script pipe (#17).
