# 2026-12-07: how the sidebar moves between Spaces (setting `space_motion`)

The owner saw that changing Space was instant and asked what an animation could look like; the
prototype page (`~/emblem-space-switch-options.html`: none, slide, fade and wash, follow the fingers)
got "I like all of them; let the person choose, also in the first-run Welcome". So all four are in.

## What it is

- Setting `space_motion` (`emblem_blueprint::SpaceMotion`: `none`, `slide`, `fade`, `follow`; **Slide**
  by default). The Settings page makes the picker from the schema ("Moving between Spaces", Tabs);
  `settings.set` validates it the same way (tests in `emblem-engine`).
- Welcome screen 2 has a "Moving between Spaces" row of four chips under the colours, shown only
  with Spaces on, one tab stop like the swatches (Left and Right move the choice). Finish sends
  `settings.set space_motion` only with Spaces on; an untouched row sends the stored value again.
- Nothing plays with the motion `none`, the `spaces` flag off, one Space only, or the system's
  Reduce Motion on (`os::reduce_motion`, read each frame): the Space changes at once, as before.

## How

- `ui/space_motion.rs` is plain data and arithmetic (no GPUI): `Motion` (the animation after a change and
  the swipe in hand), `Drag` (the swipe read for Follow), `Pose` (what one frame draws). 22 tests.
  Offsets are fractions of the sidebar's width; the two layers always sit one width apart.
- The window asks `Motion::frame` every render and asks for the next frame while `is_busy`
  (`window.request_animation_frame`). The sidebar's middle is two layers while a pose plays: the live
  one (the current Space's pins and list) and the other (`sidebar::other_layer`: the parked strip of
  the Space just left, or of the neighbour a swipe is pulling in, drawn still, with an occluder over
  it so nothing in it takes a press). Not playing, the sidebar's tree is what it was.
- The frame colours blend between the two Spaces' (`theme::blend_frame_colours`, exact at both ends);
  the name in the top button swaps (`sidebar::NameSwap`: slides with the tabs, rolls in Fade); Fade's
  wash is a disc of the new Space's colour spreading from the side the person went.
- Follow: the sidebar's `.on_scroll` first asks the window (`WindowView::space_scroll`). A swipe more
  sideways than up (after 6 points) moves the list with the fingers, never more than a width; it ends on
  the trackpad's "fingers lifted" phase, or for a wheel after a 120 ms pause (a timer; a trackpad that
  says nothing is let go after 900 ms). Past 35% of the width, or a flick (24 points at 500 points a
  second) the way it went, the Space changes and the animation carries on from where the list was; short
  of that it springs back. Momentum events after the lift are not a new swipe. The other motions read the
  swipe as before (60 points once).
- Which way the new tabs come from: the order of the Spaces in the list, except for a swipe and the
  side buttons, which say it themselves (the list wraps round).

## Checked

- `emblem-blueprint` 92, `emblem-engine`, `emblem` 931 tests pass; `cargo xtask verify` ok; clippy `-D warnings`
  on the three crates.
- In a test world with three Spaces (different accents, tabs in each): Slide and Fade photographed
  mid-animation (the old list going out and the new coming in from the right, the name swapping, the colours
  between, Fade's wash and cross-fade); Follow driven by horizontal scroll events with phases: a long swipe left
  went to the next Space, right came back, a short one stayed, a slow drag past a third went on, and the
  mid-drag frame shows the list moved with the neighbour's tabs coming in from the edge.
- Welcome screen 2 and the Settings page photographed.

## Not covered, or known

- A real trackpad's feel, and any Windows touchpad (GPUI's scroll phases there: not looked at; the
  900 ms rule is the net if "lifted" never comes). Windows: `D-01` and the sidebar are shared code, so the
  chips, the picker and Slide and Fade are expected to work; nobody has seen them.
- Not animated: the foot's dots, the peek panel of a folded sidebar, the page itself (a native view).
- The name does not swap during a Follow drag, only after it lets go.
- Changing Space by a dot, a key or a menu slides (Follow has nothing under the fingers then); a wrap by
  the keyboard goes the list's way, not the key's.
- The Welcome preview window does not animate.
