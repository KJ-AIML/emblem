# 2026-11-20: P6 integration (Dia-style chrome): the four streams merged, the seams closed, driven against the references

Branch `p6` (from `p6-base` 79ebb7f), local only, not pushed. Integrator entry for the four parallel streams (A chrome `p6-a`, B sidebar rows and bottom bar `p6-b`, C accent colours `p6-c`, D new-tab page `p6-d`). Their own entries are `2026-11-20-p6-{a-chrome,b-sidebar,c-accent,d-newtab}.md`; the plan is `docs/emblem/2026-11-20-emblem-p6-chrome-plan.md`.

## The merges

Four `git merge --no-ff` commits in the order C, A, B, D: `d6caf40` (C), `39da623` (A), `112406d` (B), `171f7b9` (D). **None had a textual conflict** (git merged `ui/mod.rs`, `page_slot.rs` and `window.rs` by itself: the four builders had kept to their own functions), and `cargo check --workspace --all-targets` was clean after each. The semantic seams were another matter and are below. The merged tree passed its 603 `emblem` tests before any seam work (525 at `p6-base`).

## The seams (each with a test that fails first, where a test can see it)

**(a) The frame colours reach every painter.** At the merge `frame_colours` was read by the window ground, the card, the toolbar hairline, the peek panel's gradient and the new-tab page; four things still painted a neutral grey that does not follow a space's tint:
- the `+ New Tab` row's hover wash (`theme.side_hover`) and the toolbar buttons' hover wash: now `tab_row::tints(Look::Side, theme).hover`, the ink veil B made for the rows (so a hover on a maroon sidebar is a lighter maroon, not a grey);
- the peek panel's right edge (`theme.rule`): now `colours.hairline`;
- three copies of "the current space's accent, 0 with the flag off" (C's `theme::current_accent`, A's `window::accent_of`, an inline one in `pages/newtab.rs`): one left, `theme::current_accent`;
- `Theme::frame`, `side_tile` and `card_edge` (no reader left but a test) and the `SIDE_TILE` constant: deleted, so the trap is gone.
The tests (in `ui/mod.rs`, source tests like the listener scans): `the_chrome_is_painted_from_frame_colours_and_veils_never_the_neutral_greys` (red first on `sidebar.rs:308` and `toolbar.rs:168`, and on the peek edge) and `the_current_spaces_accent_is_read_in_one_place` (red first on `window.rs`). `grep -rn "P6 skeleton" apps/emblem/src`: none; the `allow(dead_code)` on `icons::icon`, `theme::frame_colours`, `theme::current_accent`, `foot::open_profile_menu` and `pub mod space_forms` are all gone (no new `#[allow(`).
**Found in the drive and fixed (a clear small bug):** the toolbar pill drew `theme.field` (a blue-grey) and `theme.rule` on every card, so on the maroon card it was a cold slab (shot 03). The pill's ground and ring are now ink veils (7 % / 14 % dark, 4.5 % / 14 % light), `field::pill_veils`; the Top bar keeps the neutral pair. Test `the_pill_is_a_veil_that_follows_the_cards_tint_and_stays_readable` (ink 4.5:1 and placeholder 3:1 on the pill over all eight accents in both appearances).

**(b) The blank-tab page.**
- `WindowView::opened` no longer calls `focus_field`: it calls `focus_page` for any tab; the new-tab page's search box takes the keyboard on the next frame (`starts_in_field` is deleted). Test `the_window_opens_with_the_page_holding_the_keyboard_never_the_pill` (source test on `opened`). Live: a relaunch with a blank tab selected has the caret in the page's input and no pill (shot 12).
- **The pill is hidden on the new-tab page** (plan decision 1 and the reference: "no address is drawn on the blank new-tab page"; the page's own search box is the address field there). `field_visible(plan, left, new_tab_page)`, `toolbar::toolbar` takes `Option<AnyElement>` for the pill, and the existing `field_off_screen` rule turns a ⌘L on a blank tab into a hand-off to the page's search box. Test `the_new_tab_page_has_no_pill_in_the_toolbar`. `[decided-by-agent]` (the brief named only the keyboard; without this the page showed two search boxes). Live: File > New Tab with the sidebar folded and Tabs > Open Location… on a blank tab both leave the caret in the page (shots 15, 16).
- `open_profile_menu` in `newtab.rs` was a stub: the chip calls `foot::open_profile_menu(window, cx, this.chip.get())`; the stub and the allow are gone. Test `the_chip_opens_the_bars_profile_menu` (source). Live: a click on the chip opens B's profile menu under it (shot 11).
- **`chip_visible` keeps its second condition (tabs on the left).** B's menu is drawn by the bottom bar, which exists on every left-tabs window but not in Top mode, so there the chip would do nothing; with the sidebar folded B's function says where the profiles are. The doc comment says so now. `[decided-by-agent]`.
- The page width (`layout::plan(Input{..}).card.w`): A did not change `Input`; nothing to do.
- `line_texts` (D's 12-line copy of the suggestion wording) is `Line::texts` in `suggestions.rs`, used by the pill's panel and the page; test `a_line_says_what_it_is_in_one_place` (the five wordings, and a source check that the page carries no copy).

**(c) The Colour row.** `space_menu::rows`: `Colour…` is `Action::Open(Card::SpaceColour(about))`. B's list of eight accents is gone with `Pick::Colours`, `Pick::SetAccent`, `colour_rows`, the foot arm and `open_menu_here`; `Pick` itself was then a one-variant wrapper, so the rows are `Row<Action>` (`pick_is_current` is `space_forms::action_is_current`). `space_forms::space_menu` and `overflow_menu` are deleted with their five tests (their rows are covered by `space_menu`'s tests) and the `#[allow(dead_code)]` on `pub mod space_forms;`. Dead after that and removed: `popover::Lead::Accent`, `Row::map`, `Row::more`. Test: `by("Colour…") == Some(Action::Open(Card::SpaceColour(..)))` in `space_menu` (mutation: the row opening `Card::Icons` fails it). Live: chevron, `Colour…`, the Colour card with the eight swatches and Maroon ringed (shot 10).

**(d) ⌘L and ⌘T leave a folded sidebar folded.** `give_field_the_keyboard` (`crates/emblem-engine/src/cmds/window.rs`) no longer emits `SidebarFolded(false)`; it asks for the field (`Effect::FocusField`) for the window only, as before. The tests that pinned the old rule changed on purpose: `focus_field_unfolds_the_sidebar` is `focus_field_leaves_a_folded_sidebar_folded`, `a_blank_tab_from_the_window_unfolds_the_sidebar_and_asks_for_the_field` is `..._asks_for_the_field_and_leaves_a_folded_sidebar_folded`, `the_blank_tab_comes_with_the_sidebar_unfolded_like_a_new_tab` is `the_blank_tab_after_the_last_close_leaves_a_folded_sidebar_folded`, and the unit test `the_field_takes_the_keyboard_for_the_person_only`. All four were red against the old code (3 integration tests and the unit test), then green. Live with the sidebar folded: Tabs > Open Location… on a loaded page puts the pill in editing with the address selected and leaves the sidebar folded (shot 17).

**(e) Stale text.** `window.rs`: the suggestions panel's minimum width ("the field in the sidebar"), the foot's creation comment ("only with the flag on"; the bar exists on every left-tabs window), the test doc. `ui/mod.rs` module docs: `foot` (the bottom bar), `space_menu` (new), `space_forms`. `docs/emblem/search-menu-parity.md`: the `space.setAccent` row, the space menu and cards of the bottom bar, and the ⌘L row (the pill in the toolbar, the fold left alone, the new-tab page's box). No other row changed.

## Numbers and gates

| | `p6-base` | the four merged, before the seams | now |
|---|---|---|---|
| `emblem` (bin) tests | 525 | 603 | **601** (+7 new tests in the seams, 9 removed: the five tests of the deleted P5 menus, the Colour-row and colour-list tests of the replaced list, the window's own copy of the accent test, and the old blank-tab launch rule) |
| workspace, `cargo test --workspace --locked --no-fail-fast` | 2,454 | (not run) | **2,540 passed, 1 failed, 124 ignored** |

The one failure is `crates/emblem-domain/tests/rank_perf.rs` (`ranking_10000_entries_and_20000_bookmarks_finishes_in_a_sane_time`), the debug timing test, never touched. It is load: the Mac's load average was 16 to 24 during the run (other builds), the test took 269 ms for the slowest query against its 200 ms bound; run alone at a load of about 9 it took 219 ms and still failed; run alone with `--release` it passes (0.17 s for the whole test); and run alone again when the load had fallen to about 7 it passed in the debug profile (`test result: ok. 1 passed`, 3.19 s); and `p6` changes nothing in the ranking (the domain diff against `p6-base` is `events.rs`, `spaces.rs`, `state.rs`, all C's accent, and no domain test). Engine counts: `tests/cmds.rs` 222, `tests/spaces.rs` 65, lib 72 (unchanged by the integration: three integration tests and the unit test were rewritten, not added); the commands list is 103.

- `cargo fmt --all --check`: clean.
- `cargo clippy --workspace --all-targets -- -D warnings`: clean (one `redundant_closure` in `popover.rs` from deleting `Lead::Accent`, fixed).
- `cargo xtask verify --only layers --only never-abort --only purity --only unsafe --only commands-complete`: OK, 103 commands. (The unqualified `cargo xtask verify` runs the test gate with fail-fast and stopped at `rank_perf`: it reported `tests FAILED`, `commands-complete ok (103 commands)`; the full workspace run above is the count.)
- No gate file touched (`xtask/**`, lint tables, `clippy.toml`, `deny.toml`, `.github/**`, `scripts/**`, `docs/decisions/**`), no new crate, no new `#[allow(`; five `allow(dead_code)` removed.
- Mutations of the integration's own changes, each killed: the row `Colour…` opening `Card::Icons` (the `space_menu` test); `opened` calling `focus_field` again (`the_window_opens_with_the_page_holding_the_keyboard_never_the_pill`); `field_visible` ignoring the new-tab page (`the_new_tab_page_has_no_pill_in_the_toolbar`); the engine's old unfold (the three rewritten integration tests and the unit test were red against it before the fix); `theme.side_hover` back in the sidebar and the toolbar (the colour source test).

## The drive (world `t6i32815` then `t6i38168`, `--world` only, debug build, one WindowServer driver, screen unlocked)

Flag on, five spaces AI (Maroon), KJSC (Teal), Work (Blue), Fun (Orange), Home (Slate), a loopback server on 127.0.0.1 (a `python3 -I -m http.server` over two generated files, no network). Pictures by `screencapture -o -l <window id>` of Emblem's own window, kept in `.superpowers/sdd/2026-11-20-emblem-p6-chrome-plan/p6i-shots/` (git-ignored): 01 maroon blank, 02 teal blank, 03 and 13 loaded page (before and after the pill fix), 04 pill focused with suggestions, 05 folded, 06 peeking, 08 a 520 pt window, 09 the space menu from the chevron, 10 the Colour card, 11 the profile chip's menu, 12 a relaunch on a blank tab, 14 flag off, 15 to 17 folded sidebar with New Tab and Open Location. Input: accessibility menu clicks addressed to the process (View > Show or Hide Sidebar, File > New Tab, Tabs > Open Location…), three real mouse clicks and one pointer move as CGEvents (the chevron, the `Colour…` row, Cancel, the chip, the left edge for the peek) and one `keystroke "127"` plus one Esc, each with Emblem confirmed frontmost in the same call; never ⌘W or ⌘Q. Nothing touched the real profile or `dev`. Both worlds' files and the loopback servers were removed by exact path (single-file removes and `rmdir`); no WebKit store was created by the runs (`find -newer` on `~/Library/WebKit/app.emblem.Emblem` is empty).

Colour match, measured from the pictures against `reference-dia-style.png` (the reference's pixels): sidebar top reference #342425, ours #2e2322; sidebar bottom #382f2f vs #382d2c; card #231b1b vs #221c1c; selected pill #524647 vs #4b4141 (about 7 levels dimmer); Teal sidebar #171919 to #1c1f1f and card #171919 against the brief's #151818, #1b1f1f, #161919. The colours are within 2 to 8 levels per channel: not the difference the eye sees.

### Ranked visible differences (the five most noticeable first; the reference is about 1.4 px per point, from the lights' 32 px pitch against 22.8 pt)

1. **Vertical rhythm.** The reference's chrome is airier: the lights and toolbar icons sit about 26 pt below the window top (ours 19.8), the `+ New Tab` row about 76 pt (ours 60) and the selected row's centre about 116 pt (ours 94); rows are about 36 pt tall against our 32 (`SIDE_ROW_H`), and the reference's card starts 6 pt below the top (ours 3). The whole sidebar content sits about 16 pt higher and tighter than the reference.
2. **Sidebar width.** The reference's sidebar is about 185 pt (13 % of its window); ours is 240 pt by default (20 % at 1,200 pt), with the same 13 pt labels, so the rows have a wide dead strip on the right. (`SIDEBAR_WIDTH_DEFAULT`; the window's saved width is a person's setting.)
3. **The dots and the foot.** Reference dots are about 5 pt (the current one 6.4 pt) at a 12 pt pitch, in a quieter dim; ours are 6 and 8 pt at 14 pt. The reference's left icon is a small document, ours is a download arrow (by decision 6).
4. **The selected row.** The reference has a round favicon (an 18 pt disc) and no close button at rest; ours has a rounded-square tile (a dot for a blank tab, a letter such as "1" for a loopback page) and a small `x` on the selected row at rest (plan decision 3: close on hover and on the selected row). The pill's contrast matches (within 7 levels) but the reference's has a hairline ring.
5. **The new-tab page.** The reference's search card is a neutral #2d2d2d on every tint with an "Add tabs or files" row and a mascot of about 75 pt; ours is a 6 % ink veil (a warm grey on the maroon, #2f2a2a), a one-line hint, the 64 pt app icon, 560 pt wide against the reference's about 630. The card corner is about 14 pt in the reference and 10 pt in ours.

Not noticeable but seen: the focus ring of the Colour card's swatch row is one large rounded rectangle around two rows of four at the default width (it reads heavier than the chosen swatch's own ring); the peek panel has no space name (it hangs under the toolbar, by A's decision) and starts 2 pt higher than the docked sidebar's list; the popovers (menus, cards) keep the neutral `theme.panel`, a cooler grey than the tinted sidebar behind them.
Fixed from the drive: the pill (above). The rest are tuning, not bugs: items 1 to 3 are single constants (`TOOLBAR_H`/`CARD_TOP_GAP`/`traffic_light_position`, `SIDE_ROW_H`, `SIDEBAR_WIDTH_DEFAULT`, the dot sizes in `foot.rs`) that A's layout tests and B's dot-width tests pin, so each is a change to a test as well; they are for the owner to rank against the look he wants.

Not driven: the light appearance and a live appearance switch (the system appearance is the owner's), dragging the window by the toolbar, full screen in and out, idle CPU and the bundle size (the controller's bench), a keyboard walk through the menus, the 180 and 420 pt sidebars with the swatch card, a private tab.

## `[decided-by-agent]`

1. The pill is hidden on the new-tab page (above).
2. `chip_visible` keeps "tabs on the left" (above).
3. `Pick` was removed (a one-variant enum); `Lead::Accent`, `Row::map`, `Row::more`, `Theme::{frame, side_tile, card_edge}` deleted rather than kept behind an `allow`.
4. The pill's ground and ring are ink veils (the same idea as B's rows), not a table.

## Still open

- `rank_perf` fails in debug while the Mac is loaded and passes when it is not (above): a 2,541-test count with it green is a rerun on a quiet machine.
- The ranked differences above, for the owner (1 to 3 are one constant each plus the tests that pin it).
- A light-mode look and a live appearance switch with all eight accents.
- Review (three reviewers), `scripts/ci-local.sh`, `cargo xtask bench daily` on a quiet machine and the bundle: the controller's, after this.
- `tab.stop` and a real back/forward state (A's follow-ups).
