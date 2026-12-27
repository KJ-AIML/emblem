# 2026-12-27: a click that opens a page's question says so (#183)

## What was wrong
- An agent's click on a button that opens `confirm("Delete everything?")` was made, but the page can't be read until the question is answered. After 10 seconds the agent was told "timed out".
- An agent that is told "timed out" clicks again. That second click waited behind the question and was made once it was answered.

## What landed
- `agent.act` answers at once when the page asks an `alert`, `confirm` or `prompt`: the action was sent, `dialog_opened: true`, do not send it again. What is not known is not claimed: `is_trusted` is false, `snapshot_id` is empty.
- `agent.fillForm` answers that some fields may not be filled. A `snapshot`, `findRefs` or `waitFor` under way, and the look at a button before a click is judged, answer that the page asks a question.
- While the question waits, `act`, `fillForm`, `snapshot`, `findRefs`, `waitFor`, `pageInfo`, `storage` and `page.text` are refused at once and nothing is sent to the page. So is a held click the person allows after the question came.
- What is left of a cut-short action is stopped (`Effect::AgentCancel`): with its answer given, Stop could no longer reach it. The Mac has nothing to stop there (it answers `Ok(None)`).
- `emblem-mcp` says what to do in its own words, before the page's block: an agent follows nothing written inside that block.
- `emblem-mcp`'s `handle_dialog` text and README still said that questions in a space off screen are cancelled. Not so since #184; corrected.

OK to a `confirm` or `prompt` still waits for the person in an approved session (#176).

## Numbers
- The real app in a test world, over `emblem-mcp`, no session: 19 of 19 checks. The click answers in under 0.1 s (it was 10 s), and one click is made, not two.
- The red-team test: every attack still blocked or held. It stopped at A26 first, because A32 leaves its question waiting in the same tab and a click behind it is refused now. The test checks that refusal, then the person cancels the question and A26 runs as before.
- Two real-profile tests (one file for both systems) put a question on the page in their setup and then read the page, which no real page allows. The question comes just before `handleDialog` now; what may not act is checked as before.
- Each of the four parts broken on purpose: a test failed each time.
- Live WebKit agent tests: 9 of 9, 130 checks. Clippy for Windows on `emblem-web-wv2`, `emblem-engine` and `emblem-domain`: clean.
- `scripts/ci-local.sh` runs before the push; its counts are in the pull request.

## Not run
- Windows: the PC is off until January. What to check is in `docs/emblem/windows-status.md`.
- The real profile: tests stay in test worlds.

## Still open
- #183's second point: a pop-up opened from a Space that is not on screen (`popup::on_opened`), seen in the code only.
