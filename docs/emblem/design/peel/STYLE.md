# Emblem Peel: Welcome page tokens and GPUI recipe

## Tokens

| Name | Light | Dark | Where used | theme.rs |
|---|---|---|---|---|
| Page ground | #FFFFFF | #1B1B1D | screens 2, 3 | `PAGE` |
| Ink | #1D1D1F | #F2F2F4 | titles, labels | `INK` |
| Ink dim | #65656B | #8E8E94 | leads, hints, card body, Skip/Back | `INK_DIM` |
| Rule | #D9D9DE | #3A3A3F | panel outline, secondary button edge, dots | `RULE` |
| Card edge | #000000 8 % | #FFFFFF 8 % | card and mock outlines | `CARD_EDGE` |
| Fact card / seg track | #F2F2F2 | #232326 | fact cards, segmented track, file row | `NEUTRAL_CARD` (light), `CHROME` (dark, see note) |
| Field | #FFFFFF | #2C2C30 | mock address field | `FIELD` |
| Hover | #E4E4E8 | #2E2E32 | text and secondary button hover | `TAB_HOVER` |
| Selected segment | #FFFFFF | #3A3A3F | chosen segment | `TAB_SELECTED` |
| Pressed / switch off | #DCDCE2 | #46464C | pressed fill, switch track off | `TILE` |
| Accent | #0A64D8 | #4C9BFF | primary button, switch on, focus ring, import tick | `ACCENT` |
| Accent hover / pressed | #095AC2 / #0850AD | #62A7FF / #4388E0 | primary states | ACCENT mixed 10/20 % to black (light), 12 % to white / black (dark) |
| On accent | #FFFFFF (5.5:1) | #0B1630 (6.4:1) | label on primary | none |
| Warn | #C0392B | #FF6B5B | import error line | `WARN` |
| Mock frame | #F4F4F4 | #131313 | mock window behind sidebar | `FRAME`, tints from `frame_colours` |
| Peel corner | #91B9ED | #4070AC | fact-card flap | ACCENT mixed with white / card |
| Accents 0-7 | #6E7D91 #D0435B #EB6B0A #808B23 #2C964F #238995 #2077E9 #9F6ADC | same | swatches, mock tab tile, sticker back | `SWATCHES` (HSL converted) |
| Cobalt field | #3D64F5 > #2647D8 > #1A2E9E | #2C4FE0 > #1E36B4 > #12207A | screen 1 ground, 135° | brand |
| Paper | #F6EEDD (#FFF8EA > #EBDDC2) | same | sticker, screen-1 text and button | brand |
| Flap | #5B82FF > #B4C8FF | same | sticker back on screen 1 | brand |
| Mark (light surfaces) | #2F56F0 > #1C33B8, flap #7C9BFF > #C8D7FF | n/a | `mark.svg` | brand |
| Mark (dark surfaces) | n/a | #FFF8EA > #EBDDC2, flap #2647D8 > #5B82FF | `mark-dark.svg` | brand |

Note: dark `NEUTRAL_CARD` #2F2F2F gives `INK_DIM` 4.1:1; the dark fact card uses `CHROME` #232326 (4.8:1) so 13-point body text passes AA.

Type: system font. Display 40/44 bold; title 28/34 bold; lead 17/24 (hero) and 15/22; card title 17/22 semibold; panel title 15/20 semibold; body 13/18; label 12/16 semibold; caption 11/15. Spacing on a 4-point scale (margin 56, sections 28, cards 16). Radii: 3 tile, 6 small button, 8 button, 10 card/panel/track (Settings uses 10; `newtab.rs` `CARD_RADIUS` is 14 and is not in `theme.rs`), 12 mock window, pill = height / 2, sticker r = 305/1024 of its box, peel corner 30.

## How GPUI draws each part

- **Buttons, segmented control, file row, panels, fact cards:** `div` with `.rounded(px(..))`, `.bg(..)`, `.border_1().border_color(..)`; hover and pressed through `.hover()` / `.active()` background swaps; disabled `.opacity(0.4)` with no listener (Settings' `Look::Off`).
- **Focus ring:** an outer `div` 2 points larger with a 2-point `ACCENT` border and the ground colour between (no outline primitive needed).
- **Switch:** Settings' own `switch` (36 x 20, knob 16 at left 2 or 18).
- **Swatch:** a 26-point circle `div` (`rounded_full`); the chosen ring is a 34-point circle with a 2-point border in the swatch colour.
- **Peel corner:** a `canvas` with three `Path`s: a triangle in the ground colour over the card's corner, a shade (chord plus quadratic, ink at 10 %), the flap (chord plus quadratic, solid).
- **Mark:** two `Path`s built in the 1024 box, rotated 45° by transforming the points: body = arc (`arc_to`) closed by the chord; flap = chord closed by one `curve_to` (quadratic). Two linear gradients (`linear_gradient`). Cobalt or cream by appearance.
- **Mock window:** nested `div`s; sidebar `linear_gradient` from `frame_colours(accent, dark)`; mark as above.
- **Screen-1 field:** two stacked `div`s with linear gradients (135° and a 160° white veil).
- **Elevation:** a border; the mock window alone adds one `BoxShadow` (0, 10, blur 28, 10 % light / 40 % dark).
- **Animation:** one `Animation::new(1500 ms)` (finite, not `repeat`) driving a 0-1 value; each frame rebuilds the sticker paths: drop offset and scale (ease-out-back), shadow offset and opacity, chord x from 817 to 672 with the flap's control at `c - 1.7 (817 - c) lift` (ease-in-out cubic), text opacity and 10-point rise. When it ends, nothing re-requests a frame. Reduce motion: build the last frame directly. Screen 3 cards rise once (360 ms, staggered 60 ms); the mock cross-fades 200 ms on change.

## Not drawable, and how it was avoided

- **Blur, `filter`, `backdrop-filter`:** none in the page or the in-app mark. The sticker shadow is a flat offset copy of the body at 30 % opacity; the shade under the flap is a second, wider quadratic path at 20 %.
- **Radial gradients:** none in the page or mark; the field's light comes from a second linear veil. Only `icon.svg` (rendered once to PNG) keeps its radial glow and two blurs.
- **Clip paths:** the HTML never clips the sticker; the flap and shade lie inside the body by construction (same chord, curve inside the circle).
- **CSS `box-shadow` rings** in the HTML stand for the outer-border focus div above.
