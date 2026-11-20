# 2026-11-20: P6 final integration (F3, F1, F2 merged, five seams, gates, drive, measurements, bundle)

Branch `p6` (from 25a458d), local only, not pushed. The integrator entry after the three fix streams (`p6-f3` engine/domain/store, `p6-f1` toolbar/window/new-tab page, `p6-f2` sidebar/forms/theme). One agent, one checkout, one WindowServer driver.

## 1. The merges (real merge commits, in the ruled order)

| commit | what |
|---|---|
| `26c5dce` | `merge(P6): F3` (a blank tab makes no web view until its first navigation; lenient accent decode) |
| `fdaa859` | `merge(P6): F1` (toolbar, window, new-tab page) |
| `dd35a10` | `merge(P6): F2` (sidebar rows, bottom bar, menus, forms, theme) |
| `1583f85` | the five seams of section 2 |

**Conflicts: none textual.** `git merge --no-ff` took all three with the `ort` strategy; `ui/layout.rs` and `crates/emblem-engine/tests/cmds.rs` (touched by two branches each) auto-merged and both sides' intent survived (F2's six `208 -> 200` test literals and F1's `TOOLBAR_MIN_W` const asserts in `layout.rs`; F3's rewritten blank-tab tests and F2's two `SIDEBAR_WIDTH_DEFAULT` tests in `cmds.rs`). `window.rs`, `toolbar.rs`, `mod.rs` and `newtab.rs` were each touched by one branch only. `cargo check --workspace --all-targets` was clean after each merge. The semantic overlap the merges could not see is the blank-tab model: F1's tests (`newtab.rs` `blank()`, `window.rs` `blank_state()`) still built a blank tab as `Active` with a view, which F3 had made `Life::Record` with none. Both helpers now build the engine's tab (section 2, seam 3); the merge itself compiled and passed 661 app tests only after `editing_the_pill_of_a_blank_tab_hands_the_keyboard_to_the_page` was fixed that way. The three worktrees were removed after their merges; the branches `p6-f1`, `p6-f2`, `p6-f3` stay.

## 2. The seams (a failing test first wherever a test can see it)

1. **`tab_row`: a blank tab is not drawn as asleep.** The formula moved to a pure `is_asleep(t)` (`!has_view && !matches!(Active | Internal) && !t.is_blank()`); `tab()` calls it (a source assert pins that). Test `a_blank_tab_is_not_drawn_as_asleep`: red first on the old formula (`a blank tab has nothing to wake`), then green; Record/Sleeping/Crashed with an address stay asleep, Active/Background/Internal never are.
2. **`toolbar`: Reload is off for a blank tab** (`&& !tab.is_blank()` in `button_states`; the doc says why: `tab.reload` is a no-op there, F3). `the_buttons_act_where_their_commands_can` gained the blank case, red first (`(false, false, true)` against `(false, false, false)`). In the drive the three glyphs are dim on a blank tab (peak brightness 72 to 75 of 255) and bright on a page (144), see (b).
3. **`newtab::shows` is `tab.is_blank() && tab.opener.is_none()`**: one rule for both streams (no address AND no view, which is what `Life::Record` with no address means, AND no opener). `Life` left the production imports of the file. Tests: `the_page_is_for_a_blank_tab_with_no_opener_and_for_nothing_else` (the whole life x address x opener matrix; one mutation, the old rule, killed), `the_engines_new_tab_is_the_one_the_page_shows_for` (a real `tab.new`, normal and private: blank, no surface, `shows`, nothing placed), and F1's pop-up test kept green and made faithful (an `Active` pop-up with a view and an opener is not the page; the same tab with its view gone, a restore, is `is_blank()` for the domain but still not the page because of the opener; without the opener it is). The two helpers that built the old blank tab are the engine's now (`newtab::blank`, `window::blank_state`; `page()` and `loaded_state()` carry the view).
4. **`cmds/window.rs`: "the default, 208" is 200** (a word; no test can see a doc line).
5. **Theme L2: the tint reaches the internal pages and the bars in the card.** Fewest edits, no new constructor per page:
   - the six internal pages **paint no ground of their own** (six `.bg(theme.page)` deleted: `pages/{mod,history,bookmarks,downloads,hidden,settings}.rs`): `page_slot` already paints the slot's ground (`window.rs` hands it `colours.card` in the Left window and `theme.page` in the Top one, with the round bottom corners, which a page's own square ground used to cover), so they follow it in both modes. The one `theme.page` left in `settings.rs` is the knob of its switch (a knob, not a ground; the test pins that it is inside `fn switch`);
   - the three bars (`bookmarks_bar.rs` x2, `notice.rs`, `blocked_popups.rs`) paint a new `Theme::bar` field (the neutral chrome in `Theme::new`, so the Top window is unchanged) which `theme::card_theme(appearance, state)` makes the space's card, with the space's hairline as `rule`, in the Left window only. The window builds it once and hands it to the two bars it draws; the bookmarks bar builds its own through the same call.
   - Tests: `theme::what_is_drawn_on_the_card_takes_the_spaces_card_and_hairline` (all 8 accents x both appearances, Top mode neutral, flag off neutral; red first against a stub that returned the plain theme) and `ui::no_page_and_no_bar_in_the_card_hard_codes_the_neutral_ground` (source scan of the nine files, the knob, the slot's ground, the bars' theme; mutation `bg(theme.page)` back in `hidden.rs` killed).
   - `[decided-by-agent]` On the neutral space the bars are now the card colour (`PAGE`, `#1b1b1d` dark) and not `CHROME` (`#232326`): flush with the toolbar above them and separated by the hairline, as the toolbar already is. A step lighter would need a mixed colour per tint, which the ruling asked not to add. Seen in the drive: the bar and the page ground are the card's `#221c1c` on Maroon.

Tests: `emblem` bin 609 (before the streams) -> 657 after the three merges (F1 +24, F2 +24, F3 +0 in the bin) -> 661 after the seams (+4 net: `is_asleep`, the engine's new tab, the card theme, the page scan; the `shows` and pop-up tests were rewritten, the toolbar one extended). The per-stream counts are in the three stream devlogs.

## 3. Gates (one at a time through the heavy lock, `CARGO_BUILD_JOBS=4`, Mac load 2 to 4)

- `cargo fmt --all --check`: clean. `cargo clippy --workspace --all-targets -- -D warnings`: clean. No new `#[allow(`, no gate file, no new crate, no `unsafe`.
- `cargo xtask verify --only layers --only never-abort --only purity --only unsafe --only commands-complete` (the form is `--only <gate>`; `--help` is not an option): `commands-complete ok (103 commands)`, `verify: OK`.
- `cargo test --workspace --locked --no-fail-fast`: **2,623 passed, 0 failed, 124 ignored** (48 result lines; the task's "about 2,650" was an estimate). `rank_perf` passed inside the run (load 4) and alone (`1 passed`, 1.32 s). Per binary: emblem 661, emblem-domain 571, `tests/cmds.rs` 222, `tests/spaces.rs` 66, web-wk and the rest as before.
- `scripts/ci-local.sh`: see section 8.

## 4. The measurements (`cargo xtask bench daily`, alone, `caffeinate -di`, heavy lock, load 2 to 4, screen unlocked, nothing else driving)

Started right after the test run, before the drive. **daily FAIL, 8 of 9: checks 1 to 8 PASS, check 9 (demo-local x 3) FAIL on the two memory numbers only.** The live preflights (web-wk `--ignored`: all pass; sys-mac `window --ignored`: 52 checks) and the counted demo-local checks 1, 3, 4, 5, 6, 8 passed in all three runs (50 tabs restored, 1 with a view, **1 WebContent process**: R1).

| number (flag off) | P3d | P2 | run 1 | run 2 | run 3 | median | rule | |
|---|---|---|---|---|---|---|---|---|
| cold start, `open -n -a` to first probe answer | 381 ms | 372 | 385 | 390 | 380 | **385 ms** | limit 390.6 (P2 +5 %) | ok (+1 % on P3d; the 200 ms budget is the owner's decision since P2) |
| own footprint (50 restored tabs) | 74.1 MB | 75.9 | 89.0 | 89.02 | 89.02 | **89.02 MB** | limit 79.7 | **OVER** (+17 %) |
| total footprint (app + 6 helpers) | 128.9 MB | 132.2 | 143.5 | 143.75 | 143.55 | **143.55 MB** | limit 138.8 | **OVER** (+8.6 %) |
| idle CPU, 30 s | 0.051 % | 0.074 | 0.075 | 0.071 | 0.071 | **0.071 %** | budget 0.5 | ok (app and helpers 0.105 %) |

**The memory OVER is the known bimodal third drawable, not P6.** The bench itself documents that a single run holds an extra 15 MB IOSurface (`daily.rs`: "90 MB against 76"), P5's integration saw 74/89/104 in one run set, and all three runs here happened to be in the high mode. An A/B of the same machine and minutes, `cargo xtask bench footprint --runs 10` on each build (50 restored tabs, 10 s settle, fresh world per launch):

| build | low mode (2 surfaces, 30 MB IOSurface) | high mode (3 surfaces, 45 MB) | median | p90 |
|---|---|---|---|---|
| `main` 99421c1 (P5, flag off) | 74.8 to 76.0 MB (7 of 10) | 90.7 to 91.0 MB (3 of 10) | 76.0 | 90.9 |
| `p6` 1583f85 (flag off) | 75.5 to 75.6 MB (5 of 10) | 90.4 to 90.8 MB (5 of 10) | 83.0 | 90.5 |

The low mode is 75.6 against 76.0 (no growth), the high mode 90.5 against 90.9, total 133.9 and 149.0 against 134.3 and 149.2. The share of high-mode launches (5 of 10 against 3 of 10) is within what 10 launches can show; `ui::window::DRAWABLES` is 2 and the third surface still appears in about a third to a half of launches on both builds, so the median-of-three rule of check 9 passes or fails on the draw. **A re-run of `daily` would pass check 9 about as often as it fails; nobody should read the OVER as a P6 regression.** `[needs the owner: the bimodality is a GPUI/Metal drawable matter older than P6 and unchanged by it; the P5 devlog already asked for it]`.

**Manual measurement, once: release bundle `target/bench/Emblem.app` of this commit, flag ON, 5 spaces (Personal, AI, KJSC, Work, Fun), 20 blank tabs (4 per space; 15 of them by File > New Tab menu clicks), world `t6jm61687`, 60 s idle, `ps` samples every 10 s, load 2:**

| process | RSS (min to end) | CPU over 60 s |
|---|---|---|
| `emblem` (app) | 104.3 to 105.1 MB | 0.199 % |
| `com.apple.SafariPlatformSupport.Helper` | 23.8 MB | 0.017 % |
| **WebContent processes** | **0** (and no GPU or Networking helper either: no web view exists) | |
| total | 128.1 to 128.9 MB | 0.216 % of one core |

All 20 tabs are `life: record` in `window.probe` (no view). The `ps` CPU time has a 10 ms grain, so 0.2 % is 0.12 s of CPU in 60 s; the bench's 30 s measure of the same app (50 tabs, 1 page) is 0.071 %. This is the F3 saving seen live: **20 blank tabs, 0 extra processes**; P5's flag-on table needed a view per blank tab.

## 5. The real drive (debug build of `p6` 1583f85, world `t6j56231`, `--world` only, one driver, screen unlocked, no other Emblem running; flag on, five spaces: Personal neutral, AI Maroon (1), KJSC Teal (5), Work Blue (6), Fun Orange (2); the window 1280 x 800 pt)

Method: menu items clicked through System Events addressed to the process (File > New Tab, File > New Private Tab, Tabs > Open Location..., Tabs > Next Tab, View > Show or Hide Sidebar, History > Show All History, Emblem > Settings...); keystrokes only through a script that makes Emblem frontmost and checks it, in the same `osascript` call, before every key (typed text, Return, Delete, Esc); one CGEvent click (the chevron) with the same check and the pointer put back; `screencapture -x -o -l <window id>` of Emblem's own window; never Cmd-W or Cmd-Q. WebContent counted with `responsibility_get_pid_responsible_for_pid` (a binary started from a shell has the shell's terminal as its responsible process, so the helpers are the ones responsible to it that started after the app). Pictures: `.superpowers/sdd/2026-11-20-emblem-p6-chrome-plan/p6j-shots/` (git-ignored; `a*` blank tab and first frame, `c*` the pill, `d*` internal pages, `e*` the final look).

| | check | result | evidence |
|---|---|---|---|
| (a) | 10 File > New Tab clicks: no view, no process | **PASS** | tabs 1 to 11 all `record`; WebContent 0 before and after |
| (a) | the page's box + Return: exactly one view, loads, first frame placed | **PASS** | Return from the page's real input (`a1`, `a2`): one WebContent appears (pid 57277, none before), the tab is `active`; `a3` (0.7 s) shows the view below the toolbar, filling the card; `a7` (the first frame after `field.submit` from the same blank tab, loopback) shows the view area starting directly under the toolbar and bookmarks bar, `a8` the page, header band at the card top edge of the page area: not at the card top, not blank. See the incident below for the typed text |
| (a) | a private blank tab likewise | **PASS** | `a10`: "Private tab. Nothing you do here is saved.", 2 WebContent before and after the New Private Tab click; `field.submit` makes the 3rd (one), `a12` the page below the toolbar, "Private" kept on the row |
| (b) | back, forward, reload off on a blank tab | **PASS** | glyph peak brightness 72 to 75 on a blank tab (`a10`, `e2`), 144 on a page (`a12`, `e3`); unit test `the_buttons_act_where_their_commands_can` |
| (c) | Cmd-L (Tabs > Open Location...) then a menu tab switch ends the edit | **PASS** | `c1`: the pill editing (ring, search glyph, the whole address selected); Tabs > Next Tab -> `window.probe` selected 17 -> 18, `c2`: the pill idle on `localhost:18941`, no edit |
| (d) | Settings and History on Maroon: ground = card tint | **PASS** | History (`d1`) and Settings (`d2`): page ground `#221c1c`, the card `#221c1c` (`frame_colours(1, dark).card` is `#231c1c`), the bookmarks bar (flag on) `#221c1c`: no neutral `#1b1b1d` stripe |
| (e) | the final look shots | done | `e1` Maroon blank, `e2` Teal blank (card `#171919`, the doc says KJSC's `#161919`; sidebar bottom `#1b1e1e` against `#1b1f1f`), `e3` loaded loopback page (Teal), `e4` the space menu from the chevron (Signed in line, five spaces with their emoji and Ctrl-1 to 5, New Space, Colour..., Delete, Profile), `e5` the folded sidebar, `e6` unfolded again |

**Incident, disclosed: one request left loopback.** To type the loopback address into the new-tab page I used `keystroke "127.0.0.1:18941/"`. The colon came out as a Thai letter (the same input-source fault F1 saw: three characters under a Thai source), the text was no address, and Return on the page ran `field.submit`, which searched it: **one DuckDuckGo search page was loaded (and its own sub-requests), query `127.0.0.1<thai>18941/`, in the throwaway test world `t6j56231`**. It was my mistake: I chained the typing and the Return in two calls without looking at the "Search for" row that `a1` already showed. It carried no profile data (a fresh test world) and the world, its history row and its WebKit store were removed afterwards. I did not touch the search engine setting. From then on the text was never followed by a Return that I had not seen on screen, and the loopback address was submitted through `field.submit` on the script socket (the command the page's Return runs; `a7` to `a9` and `a11` to `a12` are that path). The real-keystroke Return path was observed only with the mis-typed text (`a2`, `a3`, `a4`).

Also seen: after `window.resizeForTest` the first screenshot showed the folded layout and the first View > Show or Hide Sidebar click changed nothing visible (the second showed the sidebar; later single clicks toggled at once). This is the stale frame after `resizeForTest` the A stream noted (a test hook, not a user path); not investigated further.

## 6. The five most visible remaining differences from the reference (the Maroon "AI" shot `e1` against `reference-dia-style.png`; the Teal reference's numbers are in `theme.rs`)

1. **The new-tab page's content.** The reference has a round mascot above an "Ask anything..." card with an "Add tabs or files" row, a microphone and a send button; ours is the app mark (a rounded square, orange diamond) above a one-line "Search or enter an address" card with a "Press Return..." hint. Ruled out of P6 (no mascot, no AI row).
2. **Extras the reference does not have on that page:** the profile chip ("Personal", top-left of the page) and, once there is history, the site tiles; the tile of an IP host still shows the letter "1" (the globe for IP, localhost and blank hosts was done in the sidebar rows only: `newtab` tiles have their own fallback). One line to fix, not in P6.
3. **The top and the width.** The reference's lights, toolbar icons and first rows sit about 6 pt lower (ours are level with the lights at 20 pt: ruled, shared with the Top mode), and its sidebar is about 184 pt against our 200 (ruled).
4. **Two small glyphs.** The reference's blank-tab row has a round grey dot where ours has the globe outline (ruled: accept), and the bottom bar's left glyph is a small document where ours is the download arrow.
5. **The card's hue.** Our Maroon card (`#221c1c`) is a touch redder than the reference's (about `#232020`); Teal matches to one level (`#171919` against `#161919`). Light mode was not driven.

## 7. Bundle

`bash /tmp/crm-heavy-lock.sh cargo xtask bundle`: `dist/Emblem.app` **16.6 MB** (budget 20 MB; the P5 bundle 16.4 MB, +0.2 MB; the binary 16.5 MB). `strings` of the binary shows `space.setAccent` (twice: the command table and the script help). Ad-hoc signed, as the bundle step does.

## 8. `scripts/ci-local.sh`

Run once at the end through the heavy lock (2 min 36 s, load 3): `cargo fmt --all --check` ok, clippy `-D warnings` ok, `cargo xtask verify` (all gates and the workspace tests) ok, `cargo deny check licenses bans`: `bans ok, licenses ok`, `scripts/notices.sh --check` ok (no third-party change), demo-local skipped (no `EMBLEM_CI_UI`; the daily bench of section 4 is the UI run). **`ci-local: ok`, exit 0.**

## `[decided-by-agent]`

1. Bars in the card are the card colour (seam 5, above).
2. The footprint A/B was run to decide whether the daily's memory OVER was P6's; it is not (above). Nothing was changed for it.
3. The manual measurement used the release bundle (the bench's own bundle id, `open -n -a`, as P5 did) and 15 of the 20 tabs by menu clicks, 5 being each space's first blank tab; `tab.new` through the script would have made bench tabs.

## Still open

- Owner: the third-drawable bimodality (`DRAWABLES` is 2 and about a third to a half of launches still hold a third 15 MB surface, on `main` too); check 9's 5 % rule on the memory numbers cannot pass reliably until it is settled.
- The tile of an IP host on the new-tab page shows "1", not the globe (one line in `newtab.rs`'s tile fallback).
- Light mode (all of P6) is covered by the contrast tests only; nobody drove it.
- The stale frame after `window.resizeForTest` (test hook).
- A drive with the real keyboard typing a loopback address needs an ASCII input source: the owner's Thai source breaks `:`.
