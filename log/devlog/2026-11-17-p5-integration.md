# 2026-11-17: P5 integration, S1 to S5 merged into `p5`

Branch `p5` (from `p5-base` at `f95d921`), local only. Integrator entry (Task 6, first half): the five parallel streams merged in the plan's order with real merge commits (`git merge --no-ff`), the seams that the merge itself broke fixed, nothing else changed. The three fix builders take the review findings and the open items below.

## Commits

| Commit | What |
|---|---|
| `fc354f2` | Merge `p5-s1` (spaces behaviour). No conflict. |
| `b2169f3` | Merge `p5-s2` (WebKit data-store routing). No conflict. |
| `89de7c4` | Merge `p5-s3` (profiles). One conflict, see below. |
| `48a4826` | Merge `p5-s4` (the foot of the sidebar). No conflict. |
| `367c0a6` | Merge `p5-s5` (menus and keys). No conflict (one auto-merge of `app.rs`). |
| `aac96eb` | `cargo fmt --all` (the S2 testkit tests were not formatted). |
| `574fdda` | Clippy findings in the streams' own code (see "Clippy"). |

`cargo check --workspace --all-targets` was run after each merge commit: S1, S2, S4, S5 compiled on the first try; S3 needed the two fixes below.

## What conflicted, and how it was resolved

1. **`crates/emblem-domain/src/state.rs`, `BrowserState::apply` (S1 against S3).** Both replaced the skeleton's eleven no-op arms for the space and profile events: S1 the seven space ones, S3 the four profile ones. Kept both: S1's `SpaceAdded .. TabMovedToSpace` arms (`spaces.add`, `rename`, `set_icon`, `move_to`, `remove_space`, `enter_space`, `move_tab_to_space`) and S3's `ProfileAdded .. ProfileSwitched` arms (`profiles.add`, `rename`, `remove`, `switch`). The comment about the icon event stays above `IconStored`.
2. **`BrowserState::enter_profile` (S3, destructures the state with no `..`) against a field S1 might have added.** Checked: S1 added **no field** to `BrowserState` (`parked`, `spaces`, `profiles` are the skeleton's, and `enter_profile` already names them: `strip`, `parked` emptied, `spaces` replaced, `profiles` kept). Nothing to decide; the compile confirms it.
3. **`SessionDoc` literal in S3's new `apps/emblem/src/profile_tests.rs` (compile error, not a textual conflict).** S1 added `current_space` and `spaces` to `SessionDoc`; S3's test built it with three fields. Took `..SessionDoc::default()`, as S1 did for the one in `wiring.rs`.
4. **Doc text.** Two comments in `crates/emblem-engine/src/cmds/mod.rs` said `spaces` was "empty until S1"; both are filled now, comments updated.

Merged by git with no conflict but read for sense:

- **`crates/emblem-engine/tests/cmds.rs` `EXPECTED`:** S1's ten rows and S3's four rows are both there; the gate reports **102 commands** (88 + 10 + 4). **`apps/emblem-bench/src/main.rs` `HELP`:** S1's ten and S3's four lines both there.
- **`apps/emblem/src/wiring.rs`:** S1's one-line literal and S3's rewrite apply together; the app's tests pass.
- **`crates/emblem-engine/src/engine.rs`:** S1's `apply_event` (the record and its `Persisted::companion`) and S3's `Engine::install_state` do not touch each other. A profile switch's records go through S3's `dest_of`, which routes `Record::Session` and `Record::Spaces` to the profile's file, so S1's companion records land in the right file.
- **`crates/emblem-store/src/{persisted,lib}.rs`:** `Persisted::companion` (S1) and `profile_files`, `RecordKind::{Spaces, Profiles}`, `load_spaces_stored` (S3) are in different places; no overlap.
- **`apps/emblem/src/app.rs` (S3, S5) and `ui/notice.rs` (S3):** auto-merged; S5's two tests that tolerated a branch without space commands are strict now and pass (the keymap's `ctrl-N` params and the menu items' `{"space": id}` / `{"profile": id}` match S1's and S3's real param structs: `index`, `space` (number), `profile` (text); S4's `command_for` uses the same names, plus `sharesSignIns`, `to`).

## Clippy (not caused by the merge; the streams stopped before the full clippy run)

`cargo clippy --workspace --all-targets -- -D warnings` stopped on six findings that were already in the streams' own code (S1, S2 and S3 each stopped early on low disk and never ran it). Fixed mechanically, no behaviour change, no `#[allow(`:

- S2 `emblem-web-wk/src/config.rs`, `erase.rs`: `wk::guard(|| done())` and `wk::guard(|| run())` became `wk::guard(&done)` and `wk::guard(&run)`; `parse_key`'s `else if let` followed by `return None` became `else { ...strip_prefix("space:")?... }` (same results).
- S1 `emblem-engine/tests/spaces.rs`: a type alias `OtherSpaces` for a "very complex type".
- S3 `apps/emblem/src/profile_tests.rs` (struct literal instead of a field assignment after `default()`) and `emblem-engine/tests/profiles.rs` (a loop over one element).

## Numbers

`cargo test --workspace`: **2,321 passed, 0 failed, 121 ignored** (Task 0: 2,077 passed, 113 ignored; before P5 2,031). The ignored tests stay ignored; the 8 more are S2's live web-wk tests (113 in `tests/wk.rs`). `emblem-domain` `tests/rank_perf.rs` passed in the full run (1 passed, 2.4 s).

Per suite after the merge: `emblem` 443 (+5 ignored) · `emblem-domain` lib 555 · engine lib 72, `cmds` 222, `profiles` 22, `spaces` 46, `pip` 42, `curtain` 40, `execute` 37, `reader` 31, `update` 21 · `emblem-store` lib 124 (109 s), `profile_files` 13, `spaces_profiles` 9 · `emblem-blueprint` 73 · `emblem-web-wk` lib 95 · `emblem-testkit` 27 · `emblem-bench` 8 · `xtask` 157 · and the rest as before.

Gates, one at a time through the heavy lock: `cargo fmt --all` clean (after `aac96eb`), `cargo clippy --workspace --all-targets -- -D warnings` clean (after `574fdda`), `cargo xtask verify --only layers --only never-abort --only purity --only unsafe --only commands-complete`: **OK, `commands-complete ok (102 commands)`**. Not run (not asked): the full `cargo xtask verify`, `scripts/ci-local.sh`, the ignored live suites, the app, any measurement.

## The three checks

**(a) Does the app put `Store::load_spaces` into the state it hands the engine?** Yes, after the merge. S1 reported that the wiring did not; S3's boot path does it: `wiring::load_profile_part` reads the spaces through `ProfileReads::load_spaces` (the real `Store` answers `Store::load_spaces_stored`), `ProfilePart::into_parts` puts them (or `home_spaces(profile)` when the file has no `spaces` row) in `ProfileParts.spaces`, and `main.rs` builds the engine's state with `BrowserState { .. }.enter_profile(parts)`, the same call a profile switch makes. So `session.restore` reads the saved spaces at launch and after a switch. (The default body of `ProfileReads::load_spaces` is `Ok(None)`, for fakes; only a reader that does not override it, none in the app, would skip it. I did not find a test that launches with a stored multi-space session and a `spaces` row and checks the restored strips; `profile_tests.rs` has launch tests for the profile and the flag, and the restore itself is S1's tests.)

**(b) The S5 card seam.** Still the stub: `app::open_space_card(kind: menu::CardKind, _cx)` only calls `request_card(kind)` (a thread-local the tests read with `take_card_request`). S4's cards (`ui::space_forms::Card`, opened inside `Foot`) are **not connected** to it: they are opened only by the foot's own clicks, the menu items `New Space…`, `New Profile…`, `Rename Profile…`, `Delete Profile…` open nothing. Two enums to map: `menu::CardKind { NewSpace, RenameSpace, NewProfile, RenameProfile, DeleteProfile }` and `space_forms::Card` (which holds the space or profile the card is about: `DeleteSpace(space)`, `DeleteProfile(profile)`, ...). The W1 builder connects them (and may drop `take_card_request` and the `#[allow(dead_code, reason)]` on `CardKind::RenameSpace` once the foot's right-click menu uses it).

**(c) Gate files.** `git diff p5-base..p5 --stat -- xtask scripts .github deny.toml docs/decisions clippy.toml Cargo.toml` is **empty**; no `Cargo.toml` or `Cargo.lock` changed either, no new crate. New `#[allow(` in the whole diff: S5's `CardKind::RenameSpace` (with a `reason`), and `#![allow(unsafe_code)]` at the top of the new `emblem-web-wk/src/erase.rs` (the permitted exception, `emblem-web-wk` is an unsafe crate; `xtask verify --only unsafe` passes). S2 found that the bench's world cleaner (`xtask/src/bench/mod.rs`, a gate file) does not know the space and profile stores of a test world; that is the owner's file, not touched.

## Open items for the fix builders (collected, not fixed here)

From the streams' devlogs, still true after the merge:

- **S2, must be understood before the live suite is trusted:** live test `an_erase_left_in_the_file_is_retried_at_the_next_launch` fails (its child process dies with SIGSEGV: the launch child, either `fetchAllDataStoreIdentifiers` first, the test world's store as anchor, or engine creation). It is in the ignored suite, so the workspace run does not see it. Also: WebKit refuses to remove a store a view used for the rest of the run (data is emptied, the identifier goes at next launch); a download of a deleted space is not cancelled by web-wk; the testkit tests were run only in the full run just now (27 pass).
- **S1:** pop-up and dialog handlers (`popup.rs`, `dialog.rs`) look at the current strip only (a parked page's `alert()` is answered with a cancel); `pip.leave` uses the current strip and so finds nothing after a space switch; turning the flag off on a space other than the first leaves the window there; `SpaceId` is reused after deleting the highest space, so its `StoreKey::Space` is too (with S2's retried erase and S3's `ProfileId` reuse: an erase that runs late can wipe the new space's or profile's sign-ins); a cap of 32 spaces the foot has to cope with.
- **S1 against S4/S5 (notice):** `tab.moveToSpace`'s answer carries `name`; `ui/notice.rs` has no "Moved to <name>" yet.
- **S3:** a new download after a profile switch can reuse an id the target profile has (needs a web-wk entry point); certificate bypasses kept by the web engine are not per profile; a `profile.switch` with a download running leaves its events without a row; a profile id is reused after a delete.
- **S4:** the cards, popovers, the "…" menu, the badge and the peek's panel keyboard were not driven live; names on hover are not there. **S5:** with one space `Next Space` and `Previous Space` read as live (GPUI ignores an item's `disabled`); `⌃1` to `⌃9` belong to Mission Control when the person turned those on.
- **Not run by anyone yet:** the real app with the flag on, two profiles, several spaces (S5 read the menus with one space and one profile only); the S3 app-level mutations (routing, one file at a time, the flag at launch, the hidden-items clear, the delete's store names, the fallback); S1's mutations.
