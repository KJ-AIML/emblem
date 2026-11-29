# 2026-11-29: downloads (pause, notices) and Settings (scroll, keyboard), QA 0.1.0

Four defects the QA passes found by driving the real app. Branch `fix/downloads-settings`, from `rc/0.1.0`, one commit per defect.

## 1. Pause turned a download into Failed with no way on
**Cause.** A pause is `cancel:` with a resume-data handler. WebKit (NSURLSession) keeps resume data only when the server takes byte ranges and names the file's version; the QA's `slow.py` sends neither `Accept-Ranges` nor `ETag`/`Last-Modified`, so the handler got nil, web-wk sent `DownloadFailed {resumable: false}` and dropped the item: "Failed", only Remove.

**Fix.** [decided-by-agent] Pause is offered only when it can work. Of the options in the brief this is the one that never stops a download the person wanted: hiding a button is safer than ending a download, and a "Download again" button would have to pick a tab and a data store (space) to restart from, which the row does not record.
- web-wk reads the response in `decideDestination` (`can_resume`: `Accept-Ranges` names `bytes` and there is an `ETag` or a `Last-Modified`) and sends `DownloadStarted {no_pause}`; `Downloads::pause` ignores a pause of such a download (`may_pause`), so it runs on.
- The engine keeps the flag on the row (`DownloadEntry::no_pause`, `serde(default, skip_serializing_if)`: old rows read as before) and `download.pause` refuses it (`Unavailable`). The Downloads page offers Cancel and Remove only.
- A failed row now says why and the way on (`Row::note`, warning colour): with resume data "It stopped before it was complete. Resume continues from where it stopped."; without, "... its server can't continue it. To get the file, download it again from its page."
- If a server claims ranges and WebKit still keeps no data, the pause ends as `Failed {resumable: false}` with that note, and the notice of defect 2 says "Couldn't pause <name>: the server doesn't allow it."

**Tests.** Live WKWebView (`wk.rs`, `download_without_ranges_is_never_paused`, a new `/slow-norange` route without the headers): `no_pause: true`, a `PauseDownload` is ignored and the whole file lands; `/slow-file` (ranges and an ETag) is `no_pause: false`; `download_progress_pause_resume` still passes. Engine: `a_download_that_cannot_resume_is_never_paused`, `a_pause_that_kept_no_data_is_a_failure_that_cannot_resume`. Page: `pause_only_when_it_can_resume_and_a_failed_row_says_why`. web-wk unit: `only_a_server_that_takes_ranges_and_names_a_version_can_resume`.
**Mutation-checked:** `may_pause` always true: the live test fails (the pause ends the download at 64 KiB, the original bug, reproduced); the engine's refusal removed: the engine test fails; Pause shown for `no_pause`: the page test fails.

## 2. A download started without any sign
**Fix.** `notice::for_download(event, before, after)`: from the row before and after the engine took a `DownloadStarted`/`Finished`/`Failed` web event, one fixed sentence: "Downloading <name>. See Downloads." (info, takes the bar), "Downloaded <name>." (info, offered), "Couldn't download <name>." (problem, offered), plus the pause case above. Nothing for what the engine caused itself (a cancel, the pause that kept its data, progress). A private tab's download says the same, also after its row went (R4: nothing is written; the app logs nothing of it). `download_name`: `downloads::sanitize`, then zero-width, separator and soft-hyphen characters dropped, other blanks made spaces, cut to 60 characters keeping the last 16 (the extension). Hooked in `Browser::web_event`. The foot's "no badge" is untouched.
**Tests.** `a_download_says_when_it_starts_finishes_or_fails`, `a_private_download_says_the_same`, `a_hostile_name_is_cleaned_and_cut` (path separators, NUL, BEL, CR/LF, U+202E, U+2028, U+200B, U+FEFF, 500 characters, Thai and emoji; the notice holds no address, credentials, token or folder). **Mutation-checked:** no invisible-character filter, no length cap, no "only when not listed yet" guard: each fails.

## 3. Settings did not scroll to its end with the bookmarks bar on
**Cause.** The page slot was `flex_1().size_full()` with the default `min-height: auto`. Taffy (CSS flexbox 4.5) gives a flex item an automatic minimum of its content's height capped at its own specified height, and the slot's height is 100% of the card. Settings is taller than the card, so the slot stayed at the card's full height and everything above it in the card (toolbar 33 pt, bookmarks bar 28 pt, a notice) pushed its bottom out of the card, which clips. The page's 28 pt bottom padding plus the last row's 10 pt hid the toolbar's 33; the bar's 28 cut the Web Inspector description. Not a `layout.rs` number: `Plan::page` was right, the flex item was not.
**Fix.** `page_slot::slot_sizing`: `flex_1().size_full().min_h(0)`, used by the slot in both window kinds. No blank space added.
**Test.** `the_slot_has_no_minimum_height_and_takes_the_room_left` reads the style the slot is built with (min height 0, grows and shrinks, full width). **Mutation-checked** (without `min_h` it fails). GPUI's layout engine is private in this revision (`mod taffy`), so the arithmetic itself could not be run in a test without a window; the QA re-drives it.

## 4. Settings could not be used from the keyboard
**What GPUI has.** `FocusHandle::tab_stop/tab_index`, `Window::focus_next/focus_prev` and `focus_visible` styles exist in rev `1478fb5`; nothing in the app (or GPUI) binds Tab to them, and actions run before key listeners (so a `TextInput`'s Tab is its `FocusPage` action).
**Fix.** Every switch and enabled button of the page is a tab stop in drawing order through one helper, `SettingsPage::control`, whose left-button release and Space/Return run the same `Rc` handler. The page root maps Tab/Shift-Tab to `focus_next/prev` and Esc to the slot (`key_act`, any of ⌘⌃⌥fn makes it a shortcut); the slot sends the first Tab from the page itself in; the search field's Tab (`InputEvent::Next`) goes on to the first control. The ring: 2 pt in `theme.accent` (dark and light), `focus_visible` so a click draws none, drawn inside a negative margin so no row moves. A stepper button at its bound is dim and not a stop, but keeps its focus handle, so stepping to the bound does not drop the keyboard.
With `fix/small-ui` (merged into `rc/0.1.0` while this was done; this branch is rebased on it): an open picker's options hold the keyboard and Esc closes them first (`picker_after_key`), a second Esc leaves to the page; the search field's Esc closes a picker before it empties the field, and its Tab goes on to the first control (one `subscribe_in`).
**Tests.** `the_keyboard_moves_presses_and_leaves`, `a_pressed_switch_asks_for_the_other_value`. The key dispatch itself needs a window: QA re-drives it.

## Numbers
`cargo test`: domain, engine (`cmds` 230), store, web-wk lib (124) and the `emblem` bin green; live `wk` download tests 2/2 (14 checks). `cargo xtask verify` OK after the rebase on `rc/0.1.0`. Before it, `rank_perf` (a 200 ms timing bound, code not touched here) failed twice while other agents were building (210 to 280 ms) and passed alone: a timing test under load.

## Still open
- [decided-by-agent] A "Download again" button on a failed row (restart from its URL in the space it came from): needs the row to keep its space; not done for 0.1.0.
- The host-set fields' Tab (`InputEvent::Next`) is still ignored: Tab from "Add a site" does not move on (the search field's does).
- Seen while doing 4, not checked live: `save_prompt.rs` says its buttons are tab stops, but nothing in the app calls `focus_next` for them.
- Live re-drive by the QA agent of all four (steps in the fix report).
