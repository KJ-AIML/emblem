# 2026-12-08: the mouse selects text in the address field and in Emblem's own inputs

The owner on the Mac: in the address bar, with `localhost:8090` typed, dragging or double-clicking
`8090` selected nothing; only the arrow keys moved the caret. In a web page the mouse selected as it
should (that is WebKit's).

## What was wrong

Not a regression. `Field` (the address pill and bar) and `TextInput` (the dialogs' and the pages'
boxes) are drawn by GPUI, and their only mouse handler, in 0.1.0, 0.1.1 and `main` before this,
focused the box. Nothing put the caret under the pointer, selected by dragging, or selected a word.
Checked against `51f006b` (before #68): the same single `on_mouse_down`. My Mac verify of #68
(the Field's new clipping and scrolling) used real keys only, so it did not see it either.

## What it does now

- One click puts the caret under the pointer; ⇧-click extends the selection from where it was.
- Two clicks select the word under the pointer, three or more the whole line.
- Dragging with the button held selects between the press and the pointer, also when the pointer
  leaves the box (left of it selects to the start, right of it to the end).
- The press that starts an edit (the pill at rest) is still only `Clicked`: it opens the field with
  everything selected, as before. A password input (`masked`) and a field with marked IME text only
  focus on a press, as before.

## How

- `FieldText` (no GPUI): `press(at, clicks, shift) -> bool` (true when a drag may follow),
  `drag_to(at)`, `select_word_at(at)` (the word the click was on, also when the offset the layout gave
  is the end of the word). Two tests: the words of `localhost:8090`, spaces, the ends, Thai; and the
  press/drag/shift/word/line/typing-replaces sequence.
- `text_input.rs`: `byte_at_pointer` (the layout's nearest caret position for a pointer, with the
  line's horizontal scroll and the long-text window) and `follow_drag`, which registers two window
  mouse listeners from the line's paint (a move with the left button held while `selecting`, the
  release), guarded (R5). `Field` and `TextInput` each have `selecting`, `press`, `drag_to`.

## Checked

- `FieldText` tests above, and the `emblem` suite.
- By hand, a test world with a real window and real mouse events (HID: press, drag, double and triple
  click with their click counts; `poke hiddbl`, `hidtriple`, `hiddrag` in the film harness): in the
  address pill with `localhost:8090`: double-click on `8090` selects `8090`; triple-click selects the
  line; a drag from the end to the middle selects `host:8090`; a click then typing inserts at the
  click; a drag from the middle to far left of the box selects to the start.
- Not run: ⇧-click and a drag with the pointer held outside the box without moving (no autoscroll:
  the selection follows moves only); `TextInput` by hand (the same code path as `Field`); Windows (GPUI
  delivers click counts and button-held moves on both; the Windows agent is asked).
