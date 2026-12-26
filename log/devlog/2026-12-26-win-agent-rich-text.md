# 2026-12-26: an agent's text stays in a rich text editor, and every fill is read back

## What was wrong
`fill` and `fillForm` set `textContent` on a rich text field. An editor that keeps its own copy of the text (Lexical, Slate, Draft.js) never saw it: it put the old text back, or showed the new text and would have sent the old. Emblem said "filled" either way.

## What landed
- `agent_type.js` (new, shared by `agent_act.js` and `agent_fill_form.js`): on Windows rich text goes in as a plain-text paste event after focus and select all. A field that does nothing with a paste gets `execCommand("insertText")`. No key is sent, so Enter cannot send a chat message.
- Every filled field, box and `<select>` is read back, once more at the end of the call. One that does not hold the value is an error in fixed words; what it holds is never told.
- A page may write a value its own way (a phone number with dashes, a card number with spaces, `- one` as a real list): that is "filled", and the answer says so. Only marks may differ: `1,5` held as `15`, or a password in small letters, is an error.
- In `fillForm`, a field that became something else since Emblem judged it is left alone.
- **Stop now stops a fill that is still working** (ADR-010 decision 3): `Effect::AgentCancel`, and the caller hears "session ended". A click still waiting for its page to be drawn is not sent either, and the activity log says `stopped`. Before, a running call was left to finish.
- `fillForm` clicks a checkbox or radio instead of setting it: pages listen for the click.

## How the way in was chosen
Seven fields in a throwaway headless Edge, local files only, 1,096 characters of Thai with blank lines, a list and quotation marks. "Kept" is what the editor's own model held.

| | Lexical 0.54 | ProseMirror 1.45 | Quill 2.0 | Slate 0.148 | Draft.js 0.11 | plain | plain, `pre-wrap` |
|---|---|---|---|---|---|---|---|
| `textContent =` (before) | lost | kept | kept | lost | lost | kept, blank lines lost | kept |
| paste, else `execCommand` (now) | kept | kept, blank lines lost | kept | kept | kept | kept | kept |

DevTools `Input.insertText` also worked, but it types into whatever has the keyboard, which a page can move between the check and the typing. The paste goes to the element Emblem judged. The editors are not in the repo; the fixture `agent_editor.html` behaves like them.

Two waits matter: an editor notices a selection up to 100 ms late, and a hidden tab runs timers about once a second. So the script waits with a timer like the page's own.

## Numbers
- `scripts/ci-local.ps1`: ok, 3312 passed, 0 failed, 35 ignored. Red team's engine twin passes.
- The whole live WebView2 suite: 32 of 32, 437 checks. The new test has 70 and takes about 55 s, most of it waiting in a hidden tab.
- The page script on the seven real fields: 14 of 14 fills kept, 7 of 7 emptied. These ran before the last review fixes, which changed how a value is compared, not how it is typed.
- A whole form with a rich text editor through the real `emblem-mcp --mode act` in a test world: filled, read back, submit declined by click and by Space (nothing reached the server), allowed once (it got the form once, with the editor's text).
- 21 breakages on purpose: every one failed a test.
- `crates/emblem-web-wk` was changed in five places and not compiled: there is no Mac here, and GitHub had no Mac runner today.

## `[decided-by-agent]`
- The error does not say what the field holds, not even for ordinary fields: the snapshot shows it, inside the untrusted block.
- Rich text in a hidden tab takes 2 to 3 s a field. After 4.5 s the rest of the rich fields of a call are refused with "fill this field in a call of its own".
- A read-only or switched-off input is refused; it used to be "filled".

## The Mac
It still sets `textContent`, because its scripts are evaluated without waiting, and it reads back at once. So a page that refuses a value at once is caught there; an editor that puts its text back a moment later is not. Not run on WebKit. `callAsyncJavaScript`, which `agent_frames.rs` already uses for `waitFor`, would let it take the Windows way: pass `true` for `settle`.

## Still open
- An ARIA combobox is not read back.
- A chat box that turns a long paste into an attachment answers "not filled".
- The Mac side above. File upload: a proposal follows.
