# 2026-11-27: Peel, the Welcome page and the in-app mark (Tasks 2 to 4)

Branch `feat/welcome-peel`, rebased onto `fix/main-mac-build` (`3417b01`, origin/main `7d1cba1` with the W1 Windows merges plus the macOS build fix). The rebase had no conflicts. Plan: `docs/plans/2026-11-27-emblem-peel-icon-welcome-plan.md`, Tasks 2, 3, 4. Design: `docs/plans/2026-11-27-emblem-peel-icon-welcome-design.md`. Visual source: `docs/emblem/design/peel/` (`STYLE.md`, `onboarding.html`). Task 1 (the icon, `xtask/src/icon.rs`, `assets/Emblem.icns`) is on `feat/icon-peel` and was not touched here.

## What landed

- **Task 2, `bba92aa`: the name, the setting and the menu item.**
  - `emblem-primitives` `url.rs`: `welcome` is an allowed `emblem:` host (8 hosts).
  - `emblem-domain` `internal.rs`: `InternalPage::Welcome` (`emblem://welcome`, title "Welcome", drawn by the window). `session.rs`: a session does not keep it (shown once; a relaunch never brings it back).
  - `emblem-blueprint` `settings.rs`: `Settings::welcome_shown: bool`, default false, read tolerantly (a file from before reads false; a wrong type falls back for that field only), listed in `NOT_ON_THE_PAGE` with its reason.
  - `emblem-engine` `cmds/internal.rs`: `PageName::Welcome`; `page.open {page:"welcome"}` opens it as any page and, the first time, emits `SettingsChanged` with `welcome_shown: true`. The marker is set when the page opens, not when it ends. No new command (128 commands, as before).
  - `apps/emblem` `menu.rs`: Emblem > Welcome… right after About Emblem, `page.open {"page":"welcome"}`, no key (unkeyed by design, as in Search). `TODAYS_MENUS` and the app-menu test updated; `docs/emblem/search-menu-parity.md` row updated.
- **Task 3, `1a146b5`: `WelcomeModel` and the first-run rule.**
  - `ui/pages/welcome.rs`: `WelcomeModel` (screens Hello, MakeItYours, Light; tab position; Spaces switch with Blue pre-selected; the bookmark step), `commands_on_finish` (`settings.set tabs_position`, `settings.set flags.spaces` only when Spaces are on or were applied on earlier and are now off, then `space.setAccent`), `commands_on_skip` (nothing), `ProfileFacts`, `first_run_decision`, the keyboard model (`on_key`, `focus_order`, `key_of`) and `leave_commands` / `needs_new_tab`.
  - `wiring::first_run` is called by `main` after `session.restore` and by the profile tests (`Run::launch` keeps it, `Run::welcome` runs it as `main` does).
  - The view, styled per `STYLE.md`: the three screens, Skip, Back, the dots, Next / Start browsing, the segmented Tabs control with its glyphs, the Spaces switch, the eight swatches with the name line, the live preview window (real `frame_colours` tints), the four fact cards, and the bookmark panel in all five steps. Leaving (Skip, Esc, Start browsing) closes the page's tab and, when what is then selected is not a blank tab, opens one.
  - `emblem-sys-mac` `panels.rs`: `open_named_text_file` (the bookmarks page's panel, also giving the file's name; `open_text_file` now wraps it; no new `unsafe`). `os.rs`: `reduce_motion()` (`NSWorkspace accessibilityDisplayShouldReduceMotion`, a safe binding).
- **Task 4, this commit: the mark and the motion.**
  - `ui/mark.rs`: `mark(size, dark)` and `mark_with(size, colours)`, one `canvas` with two paths (the body: an arc closed by the chord; the flap: the chord closed by one quadratic curve) and two linear gradients, the points turned 45 degrees by hand. Light: cobalt `#2F56F0 > #1C33B8`, flap `#7C9BFF > #C8D7FF`. Dark: paper `#FFF8EA > #EBDDC2`, flap `#2647D8 > #5B82FF`. `peel(chord, lift)` is the shared geometry.
  - The new-tab page draws `mark::mark(64, dark)`; `apps/emblem/assets/newtab-mark.png` and its `include_bytes!` are gone (about 9.7 KB less in the binary).
  - Screen 1: one `Animation::new(HERO)` (1.5 s, one shot), driving `hero_frame(t)` (the prototype's `frame(t)`: drop with ease-out-back, shadow landing, chord 817 to 672 with ease-in-out, lift 0.7 to 1, the copy rising 10 points). GPUI stops asking for frames when it ends. The page calls `cx.set_reduce_motion(os::reduce_motion())` each time it appears, and GPUI then draws the end value at once.
  - Screen 2's preview cross-fades for 200 ms on each change; screen 3's cards rise once (360 ms, 60 ms apart). Each fact card has its peel corner (a canvas, three paths). The preview's mark takes the accent with Spaces on.

## Tests

Counts after the last commit (`cargo test -p <crate>`; all pass):
- `emblem`: 827 passed, 6 ignored after the rebase (820 before it, on the old main; 793 before Task 2). New: the 14 model and rule tests, 3 keyboard and leave tests, `the_page_takes_the_keyboard_…`, `the_copy_is_the_designs_and_its_only_numbers_are_the_published_ones`, `the_peel_animation_has_a_fixed_end`, `reduced_motion_shows_the_settled_frame`, `the_preview_mark_takes_the_accent_with_spaces_on`, the 4 mark tests (`mark_paths_are_inside_their_box`, `an_uncut_sticker_…`, `the_dark_mark_uses_paper_for_the_sticker`, `the_new_tab_page_draws_the_mark_and_no_picture`), `welcome_is_in_the_emblem_menu_after_about`, and 2 profile tests (`a_new_profile_gets_welcome_once_and_a_relaunch_does_not`, `an_upgraded_profile_with_history_is_not_shown_welcome`).
- `emblem-engine`: 681 (new: `page_open_welcome_opens_the_page`).
- `emblem-domain`: 661 (new: `welcome_page_has_name_title_and_parses`; the session test now also checks that a Welcome tab is not kept).
- `emblem-blueprint`: 84 after the rebase (81 before; new: `old_settings_files_read_with_welcome_shown_false`; the round trip covers the new field).
- `emblem-primitives`: 56; `emblem-sys-mac`: 121, 2 ignored (new: `a_picked_file_carries_its_name_…`, `reduce_motion_is_read_without_a_crash`).

Review Focus 1 to 6 each have a test: 1 (`a_profile_with_data_and_no_marker_is_not`, `an_upgraded_profile_with_history_…`), 2 (`a_private_tab_is_never_the_first_run_host`, the profile test checks a normal tab; a test world follows the same rule with its own profile), 3 (`the_marker_stops_it_…`, the relaunch in the profile test), 4 (`skip_applies_nothing`, `back_keeps_the_choices`, `spaces_off_…`), 5 (`spaces_on_without_a_pick_applies_blue`, `spaces_off_runs_no_flag_and_no_accent`), 6 (`the_import_step_moves_idle_picked_done_and_failed`). 7 and 8 are Task 1's.

After the rebase, `cargo test --workspace --locked`: 3,023 passed, 0 failed, 149 ignored. `cargo fmt --all`, `cargo clippy --workspace --all-targets -- -D warnings`, and `cargo xtask verify` (layers, never-abort, purity, unsafe, tests, commands-complete 128) all pass at each commit.

## In the running app (bench bundle only)

`cargo xtask bench footprint --runs 1 --label welcome` built `target/bench/Emblem.app` (bundle id `app.emblem.Emblem.bench`). The footprint run itself used a 50-tab session, so no Welcome: own 56.9 MB. Then the bundle was opened with `open -n -a` on a fresh test world `bench-welcome-25011`, driven only through its script socket (`emblem-bench probe`, `raw tab.select`) and `kill -TERM`. No System Events, no keystrokes or clicks, no real profile.
- **First run:** the probe shows tab 1 blank and tab 2 `emblem://welcome`, `life: internal`, `private: false`, selected. The new profile was shown Welcome in a normal tab.
- **Relaunch of the same world:** one blank tab and no Welcome. The marker held and the page was not restored.
- **Idle CPU** (cumulative CPU time from `ps -o time=`, page settled long after the 1.5 s animation, window on screen, dark appearance): Welcome selected, 0.07 s over 60 s and 0.19 s over 120 s, about 0.12 to 0.16 % of one core. The blank tab's new-tab page in the same process: 0.22 s over 120 s, about 0.18 %. So in this run the page adds nothing over the new-tab page. Both are above the README's 0.05 to 0.07 % figure. That figure came from other conditions; this is a debug-free release build with the window visible, but I did not re-measure it the README's way.
- **Screenshots: not taken.** `screencapture -l <window>` answered "could not create image from window" (this terminal has no Screen Recording permission). I did not grant it, use another capture method, or capture the whole screen. So the three screens have not been compared with `onboarding.html` by eye. Reaching screens 2 and 3, and the light appearance, would also need clicks or a change to the system appearance, which I did not do.

## [decided-by-agent]

1. **The marker is set inside `page.open`** (the first time it opens Welcome), not by `settings.set`. The setting has no Settings-page field, `settings.set` only takes page fields, and no new command was allowed. Typing `emblem://welcome` (`tab.new`, `field.submit`) opens the page but does not set the marker; Emblem > Welcome… does.
2. **Emblem > Welcome… goes directly after About Emblem** (the plan's "after About"). Search's own order puts Welcome… after Settings…; say if you want it there.
3. **A test world follows the same first-run rule** as the real one (Review Focus 2: "unless that world's profile is new"). So a fresh bench world shows Welcome as its second tab, selected. The bench's 50-tab runs (`demo-local`, `footprint`) seed a session and are not affected. `bench daily` starts from an empty world and will see the extra internal tab; it was not run here (see Still open).
4. **`BookmarkStep` keeps the file name in `Importing` and `Failed`** (`Importing { name }`, `Failed { name }`, not the plan's bare `Failed`), because the design shows the name in those states too. A file that cannot be read is `Failed` with its name and the same error line.
5. **Turning Spaces off after an earlier Next turned them on sends `flags.spaces false`.** With Spaces on before the page opened, the model starts with them on and the current colour. With them off, the switch offers Blue whatever colour is stored.
6. **Leaving closes the Welcome tab** (`tab.close`), then opens a blank tab only if what is selected is not already blank. A first run ends on the blank tab that `session.restore` made, not on a second one. The closed Welcome tab goes to the reopen list like any tab.
7. **`welcome.rs` carries a working view from Task 3 on.** Clippy denies an unused model and no new `#[allow(` is permitted, so the model could not land alone. Task 4 then added the mark, the peel, the corners and the motion.
8. **The page is a 960 x 640 frame centred in the slot**, on a ground that fills the slot (the cobalt field on screen 1, `PAGE` after). A slot smaller than that clips the frame's edges; it is not scaled.
9. **GPUI approximations:** gradients have two stops, so the field is `#3D64F5 > #1A2E9E` (its 55 % middle stop is dropped) plus the 160-degree veil, and the hero flap is `#5B82FF > #B4C8FF` (no `.6` stop). Gradients on paths span the path's box at a fixed angle (body 180 degrees, flap 315 degrees). That is close to, not the same as, the SVG's user-space flap gradient. The file glyph is a bordered box with three lines, and the tick is a text check on an accent disc, not the SVG paths.
10. **"Imported 1 bookmark"** for one; the design only shows the plural.
11. **Reduce motion** is read from macOS each time the page appears (`os::reduce_motion`) and given to GPUI (`App::set_reduce_motion`). GPUI then draws every one-shot animation at its end and schedules nothing. This setting is app-wide, so other GPUI animations (none today) would honour it too.

## Still open

- **Look at it:** with Screen Recording allowed for the terminal (or by hand), compare the three screens in light and dark with `onboarding.html#1-still`, `#2`, `#2-spaces-on`, `#3`, `#3-done`, `#3-error`, and the new-tab mark at 64 points. Things to check: the field's missing middle stop, the flap gradients, the segment and swatch rings, and text metrics against the HTML (GPUI's system font has no letter-spacing setting here).
- **`cargo xtask bench daily`** was not run. Its fresh world now opens with a Welcome tab (decision 3). The checks diff tab sets and should not care, but that is unverified.
- **Left behind by the app check:** remove these two folders by hand (I was told not to delete recursively): `/Users/kjct0s_/Library/Application Support/Emblem (bench-welcome-25011)` and its WebKit store `/Users/kjct0s_/Library/WebKit/app.emblem.Emblem.bench/WebsiteDataStore/b262dbf3-c7af-55c3-a973-fb2a8b842eb5` (the UUID v5 of the world name; the other folder there, `2015a14a-…`, is an older world's and is not this run's).
- **Windows (after the rebase onto W1):** `welcome.rs` now reaches the OS through `crate::platform::sys`, as the other pages do. `emblem-sys-win` gained the same facade: `panels::PickedText` and `panels::open_named_text_file` (a cancelled no-op like its sibling panels until W4) and `os::reduce_motion()` (always `false` until W4 reads `SPI_GETCLIENTAREAANIMATION`). `mark.rs` and the model are plain GPUI and Rust. **Not compiled for Windows:** `cargo check --target x86_64-pc-windows-gnu` stops in gpui's Windows build script on this Mac, so the `emblem-sys-win` additions and the `apps/emblem` Windows build are unchecked. On Windows the menu's Welcome… and the keymap go through `platform::keymap()`; nothing in the page names a Mac key.
- **Dark-mode contrast of the mark on dark chrome** is tested by numbers (paper on `#232326` is over 12:1; cobalt would be under 3:1), not by eye.
- **Commit trailer:** the brief asked for `Co-Authored-By: Claude Sonnet 5.5`; the commits carry `Claude Opus 5.5`, which is the model that did the work (the session's attribution rule).

## Review fixes

An independent review found no blockers and the items below. Each is a new commit on `feat/welcome-peel` (no amend, no rebase), tests first where behaviour changed.

### What changed

1. **Small windows (`d2c2fc9`).** `welcome::page_layout(slot_w, slot_h)` (pure) places the page: the 960 x 640 frame whole and centred at that size and above (the design, unchanged), else the slot's size in each axis with the screen scrolling inside it (`overflow_scroll`); Skip pinned to the frame's top right; the bottom row pinned to its bottom (88 high, or 64 when the slot is shorter than 640), its margin `56 * w / 960` clamped to 12..56, the dots dropped when they do not fit between Back and Next. With the screen scrolling, Skip's row and the bottom row get the page's ground on screens 2 and 3. The view measures the slot with a canvas each frame and draws once more when the size changed. Test `skip_back_and_next_stay_in_the_smallest_slot`: at 520 x 360 (the window minimum), the narrowest card (320 x 300), 960 x 640 and 1400 x 900, Skip, Back and Next are inside the slot and the frame and do not overlap; at 960 x 640 it is the design's frame exactly.
2. **Windows bookmark step (`d7bc33a`).** `platform::CAN_PICK_FILE` (true on macOS, false on Windows until W4). Without it screen 3 is the four fact cards across the row (416 points each instead of 276; `welcome::light_layout`, pure data) and Tab never stops on Choose file…. Test `screen_three_has_the_bookmark_panel_only_where_a_file_can_be_picked`.
3. **Reduce motion (`9b704da`).** No more `cx.set_reduce_motion` (it was app-wide and ran from render). The page reads `os::reduce_motion()` when it is made and when a Welcome tab is shown anew (never per frame) into its own `still` flag; with it on, screen 1 draws `settled_hero()` with no animation (`hero_shown(still, delta)`), the preview does not cross-fade and the cards do not rise. The tests that searched the source text are gone; `reduced_motion_shows_the_settled_frame` and `the_peel_animation_has_a_fixed_end` now test `hero_shown`, `settled_hero` and `hero_frame`.
4. **Tests that could not fail, and the marker (`51d79e2`).**
   - (b) **The marker was debounced.** `page.open` emits `SettingsChanged`; the settings record went to the world writer, which writes at most once per `WRITE_DEBOUNCE` (1 s). A crash in that second lost the marker and showed Welcome again (Review Focus 3 broken). `AppHost::persist` now has the writer write that one record at once (`WriterHandle::with_store(|_| ())`, the existing write-what-waits path), once per world (`marker_on_disk`, true at launch when the stored settings have it). No new command, no gate file. Test `a_crash_right_after_welcome_opens_does_not_show_it_again`: after Welcome opens, the world's files are copied while the run still holds them (no shutdown, no flush; a dropped `WriterHandle` flushes in `Drop`, so a drop is a clean end, not a crash), and the copy is launched: no Welcome. It failed before the fix (the copy had no marker) and passes after.
   - (a) `welcome::skip_commands` is what `WelcomePage::skip` runs; `skip_runs_no_choice_and_closes_the_welcome_tab` runs it through the engine after choices were made (tabs top, Spaces on, a colour): no `settings.set` or `space.setAccent`, settings and accent unchanged, the Welcome tab closed, a blank tab selected. GPUI has no test context in this crate (no `test-support` feature), so the `WelcomePage` entity itself is not driven.
   - (c) `a_profile_with_only_history_or_only_bookmarks_is_not_shown_welcome`: a world with only a visit row, and one with only a bookmarks document (no session), are not shown Welcome.
   - (d) `the_finish_commands_set_blue_with_spaces_on_and_nothing_with_them_off`: the model's commands run through the engine: Spaces on with no pick gives `flags.spaces` true and accent 6 (Blue); Spaces off runs only `settings.set tabs_position`, and both stay as they were.
5. **Nits.** `40e2002`: `Stops::faded` multiplied the alpha twice; fixed, test with a half see-through colour (`fading_a_stop_multiplies_its_alpha_once`). `b091235`: "Imported N bookmarks" counted folders too (`bookmark.import`'s `added` is folders and links); the page now counts the links under the folder the answer names (`welcome::imported_links`); tested through the engine (a nested file: `added` 4, the page says 2; one link: "Imported 1 bookmark").

### Numbers

- `emblem`: 835 passed, 6 ignored (827 before the review fixes; new: the 5 profile tests above, `skip_back_and_next_…`, `screen_three_…`, `fading_a_stop_…`; `skip_applies_nothing` now checks `skip_commands`).
- `cargo test --workspace --locked`: 3,031 passed, 0 failed, 149 ignored. `cargo fmt --all`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo xtask verify` (128 commands): pass.

### [decided-by-agent]

These replace decision 8 (a small slot clipped the frame) and decision 11 (GPUI's app-wide reduce motion) above.

12. **Scroll, not scale**, for small slots: GPUI cannot scale a tree of `div`s. The screen scrolls in both axes (at 520 wide the design's right column is past the edge; vertical only would hide it).
13. **The slot is measured** (a canvas in the page, like `page_slot`'s) so the layout is the tested function itself, not a flex copy of it. The first frame of a new window size uses the last size; a change asks for one more frame (`on_next_frame`), then nothing.
14. **Bands only on screens 2 and 3**: on screen 1 the bottom row stays on the field (a band of one colour would cut the gradient); its buttons are drawn over the sticker when the slot is short.
15. **The marker is written at once inside `AppHost::persist`**, not in `main` after `page.open`: it covers both the first run and the first Emblem > Welcome…, and the profile tests go through the same host.
16. **The bookmark count is taken from the tree** (links under the answer's `folder`), not by changing `bookmark.import`'s answer (that would change a command's output schema).
17. **Windows screen 3**: the cards widen to fill the panel's room (416 points) rather than staying 276 with a gap.

### Still open (review fixes)

- **The import's line is said twice**: after an import from the page, `notice::for_result` also puts "Imported N bookmarks." in the notice bar, and that line still counts folders (`bookmarks::import_note` reads `added`). Left as it was, per the review.
- **Not compiled for Windows**: `platform::CAN_PICK_FILE` (one `cfg(windows)` const) and the page code that reads it are unchecked on Windows, as before (`cargo check --target x86_64-pc-windows-gnu` stops in gpui's build script on this Mac). No `emblem-sys-win` code changed.
- **Not looked at**: the small-window layout and the scroll were tested as arithmetic only; the app was not run (no screenshots, no System Events). A keyboard stop (Tab) on a control scrolled out of view does not scroll it into view.
