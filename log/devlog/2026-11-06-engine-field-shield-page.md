# 2026-11-06: field, history, Shield and page commands

Task 14 of the P0 to P2 plan. The last engine commands before the macOS adapters (Tasks 15 and 16) and the app (Task 17). 8 new commands (30 in all: `commands-complete ok (30 commands)`), history recording in `tab.webEvent`, and two folded-in fixes from the Task 13 review.

## What landed

- **`cmds/field.rs`**: `field.focus` (UI, `FocusField`), `field.suggest` (UI + SCRIPT, a `Query`: `rank` over the history and the open tabs, no event, no effect, no network), `field.submit` (UI + SCRIPT, `interpret`, then `navigate_tab` or `open_tab`).
- **`cmds/shield.rs`**: `shield.pause {host, paused}` (UI: `ShieldPaused` + the new rules) and `shield.install` (INTERNAL, at launch: the rules from `DEFAULT` and the paused hosts).
- **`cmds/page.rs`**: `page.text {id}`, `page.screenshot {id, name}` and `tab.wait {id, timeout_ms}` (SCRIPT, each `Pending` with a `Timer` on the same reply id).
- **`tab.webEvent Committed`** also emits `Visited {tab, url, title: "", at: now}`, except for an `about:` page, and `Title` emits `VisitTitled` for the page the tab is on (fix round 1: the first version put the tab's title, which is the previous page's, on the visit). Whether the history keeps them was already decided by the tab (`Event::persistence`: private and bench give `Never`).
- **`Effect::RemoveRules`** (contract change), handled by `FakeWeb` (`rules_removed`).
- **Domain (`shield::webkit`)**: `content_rules_hash(json)`, `rule_list_id(&hash)` (`emblem-shield-v1-<first 16 hex>`) and `plain_host` made public.
- **Fold-ins from the Task 13 review**: `tab.navigate` on an unselected `Sleeping` tab forgets the kept state and becomes a `Record` at the new URL; `World::views_agree()` also asserts `life.has_view() == surface.is_some()` for every tab.
- `HELP` lists the 5 new SCRIPT ids (`tab.wait`, `field.suggest`, `field.submit`, `page.text`, `page.screenshot`).

## Numbers

- 27 new integration tests in `tests/cmds.rs` (67 in all), 3 unit tests in `cmds/shield.rs`, 3 in `emblem-domain`. The registry test and `every_example_runs_as_documented` cover the 8 new commands and their examples.
- RED (`cargo test -p emblem-engine --test cmds` before the commands existed): 27 failed, 40 passed. The 40 old tests passed with the stricter `views_agree`, so Task 13's views were already truthful about surfaces.
- GREEN: 67 of 67. `scripts/ci-local.sh`: exit 0, 610 tests.
- 25 mutations of the new code, each caught: no `Visited`, an empty `Visited` title, the pause allowed from a private tab, suggestions showing private tabs to a script (and hiding them from the window), a missing timer on `page.text` or `tab.wait`, a shorter page timeout, the hash not of the JSON, no lower-casing, no unselected-sleeping branch, `field.submit` ignoring `private`, click IDs kept, the engine fixed to Google, `shield.install` without the paused hosts, a Shield that is off still installing, an empty list installed, no `MAX_WAIT_MS`, a relative screenshot path, `page.text` on a tab with no view waiting, the private guard of `page.*` removed, and the engine dropping the surface of a new view (caught by 62 tests: the new `views_agree` check). One property is not observable: the `about:` check, because `History::record` also refuses `about:`.

## Decided by agent

- `[decided-by-agent]` **The `InstallRules` hash is the SHA-256 of the JSON, not `RuleSet::hash`.** `RuleSet::hash` covers the rules only, and pausing a host changes the JSON and not the rules; a web engine that skips a list whose hash it has compiled (`Effect::InstallRules` says so) would keep the old rules after `shield.pause`. `shield::content_rules_hash` is in `emblem-domain` (which already has `sha2`), next to `rule_list_id`. Task 16 names the list with `rule_list_id(&hash)`.
- `[decided-by-agent]` **"Compiled rule set is empty" is `set.rules.is_empty() || json == "[]"`.** The shipped list is never empty, so a unit test in `shield.rs` covers it with a hand-built `RuleSet` (no rules, and only invalid rules). A set with no rules but with paused hosts also removes: an `ignore-previous-rules` rule with nothing before it does nothing.
- `[decided-by-agent]` **`shield.pause` refuses a private tab in `available`**, not in `run`, so the window can grey the item out and show the reason (`Unavailable`, "not from a private tab"). It refuses lifting a pause too: the same settings write. `BadParams` for a host that `plain_host` refuses (empty, a blank, a slash, a port, an IPv6 literal); the stored host is `plain_host`'s output (trimmed, lower case, one trailing dot dropped), which is what `to_content_rules` uses.
- `[decided-by-agent]` **Pausing an already paused host still emits `ShieldPaused` and installs again.** It is idempotent and one write; no special case.
- `[decided-by-agent]` **`page.screenshot` keeps `Wait::Eval(TabId)`; no `Wait::Screenshot`.** The engine already resolves `ScreenshotDone` against `Wait::Eval` and fails it on close and crash, so a new variant would only duplicate that.
- `[decided-by-agent]` **`page.text`, `page.screenshot` and `tab.wait` act on a private tab only in a test world** (`NotFound` otherwise, "no tab N"), as `window.probe` and `field.suggest` do. R4 says nothing on disk; the script socket is another way a private page's content could leave, and an id is easy to guess. Not in the rulings: easy to relax.
- `[decided-by-agent]` **`page.screenshot` takes `{id, name}`, a file name only** (fix round 1; first version: an absolute path). See "Fix round 1".
- `[decided-by-agent]` **`tab.wait` takes 1 to 600 000 ms** (`BadParams` outside). "Every Pending command has a timeout" would not hold for `u64::MAX`, and 0 would time out at once. (Fix round 1: a tab with no view is `Unavailable`, and a tab that has loaded answers at once.)
- `[decided-by-agent]` **`tab.wait` is in `page.rs`**, with the other two pending commands, not in `tab.rs`.
- `[decided-by-agent]` **`field.submit` answers `{id, intent}`** (`intent` is `"go"` or `"search"`). Both navigate the selected tab as `tab.navigate` does (`navigate_tab`, shared); from the script surface a new tab is a bench tab that is never selected, as for `tab.new`. Search URLs are not cleaned: they are the engine's own.
- `[decided-by-agent]` **`field.suggest` answers lines tagged `type`** (`url`, `openTab`, `search`), a wire type in the engine (`SuggestionLine`), since the domain's `Suggestion` has no `Serialize` and the domain has no `schemars`. A tab with no URL yet is not offered. Bench tabs are offered; only private tabs are hidden.
- `[decided-by-agent]` **The `Visited` event comes after `TabNavigated`**, in the same command, so the session record and the visit record are both written in one `Committed`.

## Still open

- (Closed in fix round 1: the history titles and the `tab.wait` race.)
- **Task 16 (`emblem-web-wk`)**: handle `Effect::RemoveRules` (remove the installed list, nothing if none), and `Effect::InstallRules` with `shield::rule_list_id(&hash)` as the identifier. Compile only when that identifier is new, and remove the older lists.
- **Task 17 (app)**: run `shield.install {}` once at launch (after `session.restore`), and deliver `WebEvent::TimerFired {reply}` for each `Effect::Timer`. A `Timer` that outlives its reply fires a no-op.
- The `page.*` timeout is 10 s, and not a setting.

## Fix round 1 (review): history titles, the loading bit, scoped screenshots, the script private-tab guard

The review found a bug and four rulings. All five are fixed; the tests were written first (15 of 76 failed before, 76 of 76 after).

- **History titles were shifted by one page.** `Committed` came before the page's own `Title`, so the visit took the title of the page before it: with pages A, B and C, B's entry became "Page A", and a revisit did not fix it (it kept the title it had been given). Now:
  - `Committed` emits `Visited` with a blank title (`History::record` keeps the title an entry has when the new one is blank);
  - `Title` emits `Event::VisitTitled {tab, url, title}` for the page the tab is on now (not for `about:`, not for a blank title), which `History::retitle` applies to an existing entry only: `count` and `last` stay, a blank title is ignored, the clip of `record` applies;
  - `VisitTitled` takes its persistence from the tab like `Visited` (R4), and `Persisted::from_event` turns it into `Record::Visit` from the state's entry.
  - Test `history_titles_follow_their_page`: commit A, B and C with their titles, go back to B while the tab still shows C's title: B is "Page B" with count 2. The R4 test (`visit_recorded_for_normal_tab_only`) also checks that a private and a bench page's title is on no disk.
- **`tab.wait` race.** `Tab::loading` (runtime only, not in `SessionDoc`, cleared by `Strip::close`) and `Event::TabLoading {id, loading}` (persistence `Never`, no record).
  - **Set** by the engine when the web engine accepts an effect that starts a load (`Navigate`, `Reload`, `Back`, `Forward`, `CreateView` with a URL, `RestoreView`: `starts_load` in `engine.rs`), after the `TabLife` of a new view; and by `tab.webEvent Committed` (a page that navigates itself).
  - **Cleared** by `LoadFinished`, by a crash (before the automatic reload, which is a new load if accepted), and by any `TabLife` without a view. `BrowserState::apply` keeps it false for a tab with no view.
  - `[decided-by-agent]` The engine sets it, not each command: one rule for every path to those effects (a wake by `tab.select`, `tab.close`, `tab.reopen`, `session.restore`, `tab.navigate`, `field.submit`), and a request the web engine refuses is not a load.
  - `tab.wait` answers `Ready` at once, with no wait and no `Timer`, for a tab that has a view and is not loading; `Unavailable` for a tab with no view (it had stayed Pending: a spec deviation); otherwise Pending with the `Timer` as before.
- **Screenshots write only where the world says.** `page.screenshot {id, name}`: `name` is `[A-Za-z0-9._-]{1,64}`, ends in `.png`, does not start with a dot (`BadParams` otherwise), and `Effect::Screenshot` is `{tab, name, reply}`. The effect's doc says what Task 16 enforces: the web engine writes `<world folder>/screenshots/<name>`, creates the folder, opens with `O_NOFOLLOW`, regular files only. `emblem-bench` (Task 18) copies the file where the person asks. The absolute-path check is gone.
- **A script cannot reach a private tab by being "the selected tab" (R4).** On the script surface of a real world:
  - `target()` (every command without an id) treats a private selected tab as none: `NotFound` ("no tab is selected");
  - `field.submit` does the same and opens a bench tab instead; `private: true` is `Unavailable`, "private tabs are not scriptable here";
  - `hidden_from_script` and `script_on_real_world` in `cmds/mod.rs` are the one rule; `page.*` use it too.
  - (Closed in the same round, ADR-001 F13: `target()` also gives `NotFound` for a private tab named by `id`, so `tab.close`, `tab.navigate`, `tab.select`, `tab.move`, `tab.pin`, `tab.reload`, `tab.back`, `tab.forward` and `page.*` cannot name one on a real world, with the same message as for an id that was never used. `tab.selectIndex`, `selectNext` and `selectPrev` work on `visible_strip`: the non-private tabs only, a private selected tab counting as no selection, so they never select or answer a private id. The window and test worlds are unchanged. Tests `script_cannot_name_private_tab_by_id` and `script_select_steps_skip_private_tabs`; RED was 2 failed of 78.)
- Minor: the "pausing twice" step now checks the set of hosts, the one ignore rule, the saved settings and the install count.

Numbers: 76 integration tests in `tests/cmds.rs` (9 new, 7 rewritten), 6 new domain tests (`retitle`, `VisitTitled`, `TabLoading`, `Strip::close`), 2 new store tests; the on-disk R4 test in `emblem-store` now also sends `VisitTitled` and `TabLoading` for a private tab. `FakeWeb` is unchanged. `scripts/ci-local.sh`: exit 0, 629 tests. 22 mutations of the new code were each caught: the tab's title on the visit, no `VisitTitled`, `retitle` taking a blank title, `LoadFinished` not clearing, `tab.wait` ignoring the bit or the view, the engine not marking a load (or marking a blank `CreateView`), `Committed` not marking, a crash keeping the bit, a no-view tab loading, four name rules (slash, leading dot, `.png`, 65 characters), `target()` and `field.submit` not hiding the selected private tab, `private: true` allowed, and the guard ignoring the test world or the surface.

Still open:
- **Task 16**: the web engine must end every load it starts with `LoadFinished` (or `ContentCrashed`), including a `Back`/`Forward` that goes nowhere and a load that fails; otherwise the tab stays `loading` and `tab.wait` waits for its timeout. It must also implement the screenshot rule above.
- (Closed in the same round: `tab.new {private: true}`, `tab.newPrivate` and `field.submit {private: true}` from a script on a real world are `Unavailable`, "private tabs are not scriptable here" (`refuse_private_for_script` in `cmds/mod.rs`); a test world and the window may open one. `script_new_tab_is_a_bench_tab_and_never_selected` keeps its private-tab part in a test world, and `script_new_private_refused_on_real_world` covers the real world.)
