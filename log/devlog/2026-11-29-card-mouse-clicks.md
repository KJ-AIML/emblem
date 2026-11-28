# 2026-11-29: the confirm cards could not be answered with the mouse

Owner report: on the profile "Delete" card (and any card with Cancel and a confirm button) a click on either button did nothing; only Return, Escape and Tab worked.

## Cause
`PressOrigin` (P6 review L10) keeps where a press began, so that only a release over the same button counts as a click. A card has TWO buttons and ONE `PressOrigin`. GPUI runs every `on_mouse_up_out` listener in the capture phase, BEFORE the `on_mouse_up` of the button under the pointer. A release over Cancel is "outside" for Delete, so Delete's `up_outside()` cleared the press that began on Cancel, and Cancel's `up_on` then found no press: no click ever counted, on either button. Shown live with temporary probes: `root capture mouse_down`, `button mouse_down Cancel`, `button mouse_up_OUT` (Delete's), `button mouse_up Cancel origin=None`.

## Fix
`PressOrigin::up_outside(button)` forgets the press only when it began on that same `button`. One call site (`pill`, `move` closure). Aborted presses are still forgotten (a release off the button that began the press), and the P6 L10 guarantees still hold.

## Tests
- New `a_release_outside_one_button_does_not_erase_a_press_on_the_other`: replays GPUI's order (every non-hovered button hears "outside" first, then the hovered one hears "over") for both buttons, plus release-away and cross-button releases.
- Mutation check: with the old behaviour (`up_outside` ignoring the button) the new test FAILS; with the fix, 52 `space_forms` tests and the whole `emblem` bin suite (836 passed, 6 ignored) pass. `cargo clippy -p emblem --all-targets -- -D warnings` clean, `cargo fmt` clean.
- Live, a debug build in test worlds `bugrepro*` (HID clicks from `poke`, Emblem frontmost, own window only): before the fix a click on Cancel left the card open; after it, Cancel closes the card, Delete deletes the profile and switches to Personal (as the card says).

## Why it was not caught
- The P5 devlogs list the cards and the foot menus as "not driven live" (`p5-integration.md`, `p5-integration-2.md`); the P6 L10 change was covered by unit tests of `PressOrigin` alone (one origin, one button at a time) and a source-text test that checks the closures contain certain calls, not that two buttons work together.
- `emblem-bench` has no mouse command: scripted runs drive commands and keys, so no automated run ever clicked a card button.

## Still open
- [decided-by-agent] Add a click command to the script socket (test worlds only) so `cargo xtask bench` or a gate can click a card's Cancel and Delete end to end.
- Re-drive the other mouse-only paths listed as "not driven live" in the P5 devlogs (`+`, the badge, the "..." menu, the peek's panel) with a real mouse.
