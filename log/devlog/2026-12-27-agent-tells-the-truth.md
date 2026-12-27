# 2026-12-27: `find` and `act` say what is true

From an agent's report after real use: `find` with refs answered "0 matches" for a button that was there, `act` answered "did not navigate" a moment before the page moved, and "stale-ref" did not say why.

## What landed
- `agent.findRefs` maps the page as it is now, then searches. No snapshot is needed first, and the refs it returns work in `act` and `fillForm`, in frames too.
- `find` answers only what the page shows now: not what is hidden, and not an element twice after its name changed. On a page no snapshot has named, each search starts its refs at numbers of its own (2000, 4000, ...), so a ref kept from the page before stays stale there.
- Windows: a frame keeps its name (`f1`) as long as the page is the same, whatever frames come and go. Before, the names went by position, and `f1:e3` could become an element of another frame.
- `agent.act` answers `url` and `loading` as well. On Windows a click, a double click, Enter, Space, `select` and `check` wait up to 250 ms for the address to change, and up to 4 s when the tab is on its way to another page. A new page at the same address (a form that comes back) counts as a move. A ref in a frame is judged by the tab's address, not the frame's.
- An action that was done is not reported as failed when the page is replaced while it is read: it is read once more, and if that fails the agent is told that the action was done and must not be repeated.
- Windows: `pushState` left the tab "loading" for good, so `wait_for` ran into its time limit on pages that draw themselves. It now ends.
- A stale ref names the page the tab shows now and says that it lacks the element. `emblem-mcp` tells the agent what to do in its own words, outside the untrusted block.
- Tool texts and the README of `emblem-mcp`.

## Mac
- The shared parts apply to it. It does not wait after a click (G-14). `emblem-web-wk` was edited without a compiler: see "Needs Mac verify" in `docs/emblem/windows-status.md`.

## Numbers
- `ci-local`: ok, 3,320 passed, 0 failed, 36 ignored.
- Live WebView2: 32 of 33 tests in the whole run. `the_app_draws_the_page_menu_and_answers_it` got no right-click menu there and passed 3 of 3 alone, on the same code.
- 12 breakages on purpose, all caught (one by a test the script's filter had left out; run by hand).
- `agent_acts_on_a_tab_never_shown`, limit 5 s: 1.4 to 1.5 s with the PC quiet. While the PC was busy, 0.9 to 4.2 s without the wait and 5.0 s with a wait of 400 ms.
- Two independent reviews. The fixes to the second were not reviewed again.

## `[decided-by-agent]`
- 250 ms: a click that moves nothing answers that much later. 400 ms was tried first and broke the time limit of `agent_acts_on_a_tab_never_shown` (5 s) on a busy PC.
- A page that moves later than that is not waited for: the tool text points to `wait_for`.

## Still open
- On the Mac `navigated` is always false for a ref in a frame, and frames are still named by position (not looked at).
- A page that calls `pushState` in the moment between `tab.navigate` and the start of that load ends `wait_for` early.
- `LoadFinished` now also follows `pushState` on Windows. The password work must know: its last check after a sign-in runs on it (off today, `sign_in_forms: false`).
- After a move the answer has no diff ("no prior snapshot"): the snapshots go with the address, on Windows after `pushState` too.
- Each `find`, like each snapshot, attaches to the frames of other sites again, and nothing detaches them.
- Refs start again at `e1` on each new page that a snapshot or an action names, so a ref kept from the page before can name another element there. As before.
- In a tab that is not on screen, Chromium slows a page's timers to one a second: a page that moves by `setTimeout` is often later than the wait.
- When the next page takes more than 4 s, `act` says `loading`, but `wait_for` without a condition may still answer at once, about the old page.
- `network_idle` counts finished requests only and can answer too early.
- From the same report, for the owner to decide: sharing one tab instead of a whole Space, and choosing the Space on the approval bar itself.
