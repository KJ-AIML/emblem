# 2026-12-27: a page's question in a Space that is not on screen waits

Found by the Mac check of #176 before 0.1.6.

## What was wrong
- `dialog::on_dialog` looked for the asking tab only in the Space on screen. A tab of any other Space counted as gone, so its `alert`, `confirm`, `prompt`, sign-in, certificate, download, camera and microphone questions were answered with a cancel at once.
- An approved agent works in the Agent Space, which is usually not on screen: a page's "Delete?" got Cancel, and the agent's OK had nothing left to answer. The same went for a page the person left in another Space.
- It failed safe: nothing was ever answered OK. In 0.1.5 too.

## What landed
- `on_dialog` finds the tab in whichever Space holds it (`strip_holding`), as the agent's side did already. The question waits on its tab, is not shown over another Space's page, and shows when the person goes there.
- Nothing else had to change: a tab with a waiting question is already kept awake in every Space, and closing it answers with a cancel.
- The tests' rule "every question the web engine holds is on its tab's queue" now looks in every Space.

## Numbers
- `scripts/ci-local.sh` on the Mac: ok, 3,523 passed, 0 failed, 164 ignored.
- The new test `a_question_in_a_space_not_on_screen_waits` fails without the fix: the page got `Cancel`.
- On the Mac, in a test world, through the real `emblem-mcp` in an approved session, with Personal on screen: before, the page got Cancel. Now the question waits, Deny leaves it waiting, and Allow once answers OK once. The bars were pressed with real clicks.

## Not run
- Windows: shared code, no OS branch. To be checked there with the new build.

## Still open
- `popup::on_opened` looks for the opening tab in the same way, so a page in a Space that is not on screen probably cannot open a new tab. From reading the code, not run.
- The click that opens a page's question answers "timed out", though it was made: a page that waits on a question cannot be read afterwards. Seen on the Mac; by the code it is the same for a tab on screen.
