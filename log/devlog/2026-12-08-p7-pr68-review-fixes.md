# 2026-12-08: Mac review findings on #68 closed (`win/polish-and-parity-gaps`)

The Mac reviews of `a0f8bdd` and `92946ad` left three Windows findings and one wording fix. All four are done, and the branch is rebased on `main` `6566d29` (#71, the `rank_perf` fix).

## What landed
- **1. `key_watch::stop()` from inside the hook callback** (`crates/emblem-sys-win/src/key_watch.rs`). `dispatch_seen` used to hold the slot's `RefCell` borrow while the handler ran, so a `stop()` from the handler failed its `try_borrow_mut()` and did nothing. The switcher's "window gone" backstop would then leave `WH_KEYBOARD_LL`/`WH_MOUSE_LL` installed. Now the handler is taken out and the borrow released before it runs (`dispatch_in`): `stop()` removes both hooks at once, and `start()` from inside works too. The running closure lives on the dispatcher's stack and is put back only if the same watch is still live. The `retired`/`in_callback` bookkeeping is gone.
- **2. Right-click Save is trusted only when picked** (`crates/emblem-web-wv2/src/context_menu.rs`, `download.rs`).
  - **Why Emblem draws the menu:** WebView2's own menu never tells the host which built-in item was picked. Emblem now draws the page menu itself, using WebView2's custom-UI path: `Handled`, a deferral, and `SelectedCommandId`. The pruned item tree is read into `Row`s and shown as a native popup (`TrackPopupMenuEx`, `TPM_RETURNCMD`) after the event returns (`WM_APP_CONTEXT_MENU`). The pick is handed back, so built-in commands run as before and Emblem's own items still raise `CustomItemSelected`.
  - **Trust:** only a picked Save item trusts its one URL (`TrustTracker::expect_save_pick`, one-shot). Opening the menu trusts nothing (the Mac arms `MenuIntent::Download` at the pick the same way).
  - **Keyboard:** while the page has focus, keyboard focus is in WebView2's process, so the window is brought forward and focused for the menu, and focus is handed back to the page after. Arrows, Enter and Esc work.
  - **Fallback:** if the menu cannot be read or deferred, WebView2's own menu shows, with no pre-authorization.
- **3. Woken tab can no longer stay "loading"** (`crates/emblem-web-wv2/src/view.rs`). `LoadFinished` of a woken tab waits for the scroll restore's CDP callback, or for a 1.5 s timer on the container `HWND`, whichever comes first (`claim_restore_finish`; a stale load's callback is ignored).
- **4. Docs:** `windows-status.md` "Needs Mac verify" now says the Field clip/scroll and the four New Tab changes are Mac-visible. The `G-09` parity row describes the host-drawn menu and the Save As picker difference.

## Numbers
- New tests: `key_watch` 4 (3 through the thread-local API, 1 with live Win32 hooks calling `stop()` inside `dispatch_seen`), `context_menu` 3, `download` 1, `view` 1.
- `scripts/ci-local.ps1` on the rebased head: `ok`: fmt, clippy `-D warnings`, `cargo xtask verify` (**2,815 passed, 0 failed, 24 ignored across 53 suites**; `parity ok: 260 OS branches in 33 files, 40 registry entries`), `cargo deny check licenses bans`.
- Live, debug build, `--world qa-menu`, local HTTP page whose script runs a same-URL `<a download>` 2.5 s after `contextmenu`:
  - Menu: a native Windows 11 popup owned by Emblem's process, dark like the rest of the window, with rows "Open Link in New Tab", "Save link as", "Copy link", "More tools ›".
  - Esc, then the script's download: gated ("127.0.0.1 wants to download file.bin — The page started it without a click"). Under the old code it was pre-authorized for 15 s.
  - Save link as (picked with Down, Down, Enter; Save As picker answered after 20 s): "Downloading file.bin. See Downloads.", no prompt, and the file is in the world's own `Downloads` (R9).
  - Open Link in New Tab: a background tab opens.

## [decided-by-agent]
- The owner chose the host-drawn menu over a shorter window or no pre-authorization (2026-12-08).
- `SAVE_PICK_TTL = 120 s`. WebView2's `saveLinkAs`/`saveImageAs` show a Save As picker first and raise `DownloadStarting` only once it is answered; the 15 s `EXPECTED_DOWNLOAD_TTL` expired while a person was in the picker (seen live). The trust is still one-shot, for that URL only, and never given without a pick.
- `key_watch`: the borrow is released around the handler, instead of the suggested "stop requested" flag, so the hooks go at once rather than after the callback returns.
- Fallback `LoadFinished` after 1.5 s; the restore normally takes tens of ms.

## Still open
- **Downloads held behind the gate write a temp file into the system Downloads folder** (seen once, live). A gated (held) download left a `<guid>.tmp` of the file's bytes in `%USERPROFILE%\Downloads`, even in a test world, and it stayed after Cancel. WebView2 starts fetching into its default download folder while Emblem's deferral is held. This is not new in this change, but it touches the real folder (R9) and leaves litter. A likely fix is `ICoreWebView2Profile::SetDefaultDownloadFolderPath` to the world's/profile's downloads folder; it needs its own issue.
- WebView2's "Save link as" shows a Save As picker before saving (the Mac saves straight away); the file still lands in Emblem's downloads folder, not where the picker points. This is noted in `G-09`.
- Menu access keys follow the active keyboard layout, as in any Win32 menu (with Thai active, `K` does not pick "Save lin&k as"); arrows and Enter always work.
- "More tools ›" still lists WebView2's submenu items as-is; `should_drop_builtin` prunes the top level only.
