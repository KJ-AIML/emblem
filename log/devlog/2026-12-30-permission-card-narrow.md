# 2026-12-30: the permission card fits narrow and low windows

The owner asked if the card that asks for permission at the top is responsive and free of lag. Measured in a test world: it was quick, but not responsive.

- **An agent's ask** put five buttons in one row that could not wrap. In a window 700 pt wide **Options** was cut; at the smallest width (520) **Options** and **Full access** were gone and **Deny** was half cut. In a low window the pill cut its own bottom, where the buttons are.
- **The camera question** at 520 pt showed the old picture stretched to the new height, with no buttons, and stayed so.

## What landed
- **`ask_bar::layout`:** the buttons wrap. The views know the room they have (`Room`: the pill's width and the tallest it gets), so when all of it does not fit it is the words that scroll. An agent's three answers stay together, under **Options** and **Full access**.
- **`emblem-sys-mac::overlay`:** a new size draws a second frame (`Redraw`). The trace showed that the right frame was drawn once, 13 ms after the one before it, and never reached the screen; GPUI had nothing more to draw. It is in `Overlay`, so every panel over the page has it, not only this card.

## `[decided-by-agent]`
- The words may be 320 pt tall (was 260): an agent's ask with Full access then fits whole in the narrowest window of a normal height.
- Why the first frame is lost is not known (Core Animation or GPUI's display link). The second frame costs one drawing for each size change and nothing at rest.
- The views are laid out by GPUI, which the app's tests do not run: the tests cover the numbers, photographs cover the rows.
