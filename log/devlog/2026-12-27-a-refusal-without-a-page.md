# 2026-12-27: a wrong password a page refuses in place is never offered (#15)

## What was wrong
- #15 was fixed in November for sign-ins that load a page: the first page after the send decides. A site that checks the password by script and says "Wrong password" in place loads no page, so the next page the person went to decided, whatever it was.
- In the released 0.1.7, wrong password first, Emblem then offered to save it after: a link, a "Forgot password?" button, half of another password and then that button, and an address typed. 4 of 6 wrong-password cases.
- A second fault behind it: the forms script took a press of any button as a sign-in being sent, "Forgot password?" included. That sent the wrong password again.

Passwords are off by default and on the Mac only.

## What landed
- **The forms script says when the person moves on** (`refused`, `WebEvent::SignInRefused`): this page sent a sign-in, its password box is still there, and the person follows a link to another page, presses a button or link that gives the sign-in up, presses Escape, or types over the password that was sent. The tracker drops the held password at once (`Tracker::on_refused`). Only the person's own events count: a page whose script presses its own link once the sign-in worked is still offered.
- **Buttons that give a sign-in up never send it**: the password is lost, another way in ("Continue with Google"), or cancel, close and back. Ten or so languages, Thai included.
- **Leaving by the browser asks the page being left** (`Tracker::on_leaving`: an address, back, forward). A box still there is a refusal; no box means it worked and the person is asked, for the site it was sent to. No answer before the next page is there: dropped. A reload is not leaving: the page it loads decides.
- Once a new document has committed, nothing here applies: the November rule decides, single sign-on included.

#14 ("Not now" did nothing) was fixed in November too and never closed; checked again below.

## Not covered, on purpose
- "Reset password" is not on the list of buttons that give up: it is also the button that sends a new password.
- A sign-in box closed by a click beside it. A click on nothing is also what a person does while waiting.
- A button in a language or in words the list does not know: the press counts as a send, as before.

## Checks
- The real app in a test world, no mouse: 9 of 9 (5 of 9 in 0.1.7). Three right passwords (by script to a new page, in place, an ordinary form) are still offered.
- Live WebKit: a new test with real clicks and keys, 20 checks, among them that the old page's answer comes before the next page.
- "Not now" pressed with the real mouse in the real app (#14): the bar closes and stays closed.
- Eleven parts of the fix broken on purpose, one at a time: a test failed each time.
- The page script stays under its 16 KB limit (16,363 bytes): the word lists were cut to fit, the limit was not moved.
- `scripts/ci-local.sh` runs before the push; its counts are in the pull request.

## Not run
- Windows: it has no passwords yet; the shared code is linted for it.
- The real profile, the login keychain and real passwords: test worlds and made-up passwords only.
