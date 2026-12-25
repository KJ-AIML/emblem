# 2026-12-25: what a page draws over a frame stops an agent's click in it (#156)

Branch `fix/agent-frame-cover`, from `main` 0722fdf. Mac controller.

## What was wrong
#153 checks a click against the frame it is in. A banner that the page draws over the whole frame (a card
form, say) is not in that frame, so the click went through it. In the new test, all five covered frames
were clicked.

## What landed
- `agent_frame_aim.rs` (`FrameAim`, shared, no web engine in it): the walk. The frame aims; then the page
  around it is asked if the frame is on top at that point; then the page around that one, up to the page.
- `agent_act.js`: `framePath` (which of its parent's frames am I) and `checkAround`. They use only what works
  across origins: `parent`, `length`, an index, `===`. Nothing is posted between frames, so a page can
  neither see the question nor forge the answer.
- The engines run the scripts: `aim_in_frame` (macOS), `FrameWalk` (WebView2).
- `click`, `dblclick`, and `check` on something that is not a real checkbox. The refusals are #153's.

## [decided-by-agent]
- Anything that cannot be checked is refused ("the page around its frame cannot be checked"), not clicked.
- A frame in a shadow tree is not in its parent's list. It is told by its size; if several fit, all of them
  have to be clear.
- Clicks in frames stay scripted (`is_trusted: false`). The walk ends with the point in the page's own view,
  so they could be made real ones later.

## Tests
- `agent_never_clicks_through_what_covers_a_frame` (live WebKit, 22 checks): same and other origin, a frame in
  a frame covered at either level, shadow trees, below the fold; on screen and never shown. 1 to 4 ms a click.
  Without the walk, 12 of them fail.
- The same name in `emblem-web-wv2` (one covered and one clear frame of another origin). **Yours to run on
  Windows**: from the Mac it is only compiled.
- 6 unit tests of the walk.
