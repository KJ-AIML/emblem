# The address bar asks

A site's or an agent's question no longer has a strip across the window. The address bar grows into the
question. The owner chose this look ("B") from three drawn options.

## What landed
- `ui/ask_bar.rs`: one overlay pill over the toolbar and the page's top edge, for one ask at a time: the
  oldest agent ask, else the selected tab's dialog. The page keeps its frame, so it no longer jumps.
- `dialog_banner` and `agent_sheet` still say what is asked and answer it; they are drawn in the pill.
- The pill never covers the toolbar's buttons, the agent's **Stop** or the caption buttons. Where that
  leaves less than 440 pt it hangs under the toolbar.
- The approval shows everything ADR-010 decision 3 asks for (name, signature, pid, path, mode, spaces,
  three buttons) and every warning. The two pickers are behind **Options**.
- Site names and paths wrap; none is cut. A long message scrolls and its buttons stay in view.
- New colours: amber (`attention`) for an agent's ask, a filled main button. Four icons.

## How it is kept honest
- The half second in which clicks do not count starts when an ask comes on screen, also when it comes back
  from behind another ask or tab, and again when **Options** moves the buttons.
- `PersonsClick` is still made only in `agent_sheet`'s own listeners.
- While the address is being edited the pill waits. A new agent ask ends the edit, as before.

## Fixed on the way
- Windows overlays had a caption's frame: 8 px too far right and 16 px too narrow. They have none now, so
  the suggestions, the App Menu and the save bar are where they were meant to be.
- The agent indicator pushed the window's close button half out of the window. The address field makes room.

## Tests
- Unit tests for the place, the height, the order and the colours' contrast.
- Live on Windows, debug build, test worlds, posted clicks: camera, microphone, confirm, a long alert,
  prompt, sign-in and download; an instant click (ignored), Enter, Esc, Ctrl+L, tab switches, moving the
  window, widths 1216 to 560, tabs on top, dark and light, Thai text.
- `scripts/try-agent-approval`, `-origin`, `-space` and `-confirm`, unmodified: every check passes.

## Gates
fmt, clippy and deny are clean; `cargo xtask verify` OK: 3251 tests passed, 0 failed, 26 ignored.

## Mac
The same code draws it there. Not run: this PC cannot build the Mac app. To check on a Mac: the pill over a
page, typing in a sign-in (the overlay becomes the key window), and Esc for an agent's ask.

## [decided-by-agent]
- The approval keeps a second row, taller than the drawing: ADR-010 wants the path and all three choices
  in view.
- "Allow for this session" is spelled out, not shortened to "Allow".
- A dialog that wants typing waits while the address is being edited; before, it took the keyboard.

## Still open
- The Mac check above.
- WebView2 asks for the microphone and the camera as two questions, one after the other (as before).
