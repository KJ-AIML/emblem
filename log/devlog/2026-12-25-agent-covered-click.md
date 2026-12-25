# 2026-12-25: an agent clicks only what a person could click (#153)

Branch `fix/agent-covered-click`, from `main` f25c13c. Mac controller.

## What was wrong
"Is anything over the target?" was asked only of a click that could be aimed. The others went out as a
script's click with no check:
- **Mac, a tab never shown** (an agent's own tab, the usual case): the page had no size until after the
  aim, so no click was ever aimed. A "Pay now" under a cookie banner was clicked. #152 fixed the same
  thing on Windows, and said the Mac was fine: it was not.
- both systems: any click in a frame, on a target with no size, or on one outside the view.
- both systems: `check` on something that is not a checkbox (a plain button) clicked it unchecked.

Site grants and held confirmations applied to all of these.

## What landed
- `agent_act.js`: one `aim` for every click, native or scripted, page or frame. It looks for a point where
  a click reaches the target: on it, in it (shadow trees too), or on its label. Covered:
  `obscured: ...`. Nothing in view: `not visible: ...`. It never clicks blind.
- `emblem-web-wk`: `agent_view` gives a page nobody has shown its size before the first script runs.
  Clicks there are real ones now (`is_trusted: true`).
- `emblem-mcp`: an agent is told why. Before, both refusals came back as "could not do that". Our own
  sentence, and the page's name for what is in the way inside the untrusted block.

A false refusal went with it: a custom element whose button is in its shadow tree was called covered by
its own button.

## [decided-by-agent]
- A target with no size or outside the view is refused, not clicked by script. A checkbox drawn by its
  label, and a button with no box of its own (`display: contents`), still work. In "I accept the terms" the click
  goes beside the link.
- Not aimed: `check` on a real checkbox or radio, `fill`, `select`, and `press`. They set a field or use
  the keyboard, which a cover does not stop for a person either.

## Tests
- `agent_never_clicks_what_a_person_could_not` (live WebKit): 40 checks, on screen and never shown.
- `agent_acts_on_a_tab_never_shown` (live WebView2) has a no-size button, an off-view one and a label.
  **Yours to run on Windows**: from the Mac it is only compiled.
- `a_click_that_cannot_be_made_says_why` (`emblem-mcp`).

## Still open
- Something in the page over a whole frame is not seen from inside that frame: a click in the frame is
  checked against that frame's own content only.
