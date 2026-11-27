# Emblem Peel: final Welcome design

**Files.** `onboarding.html`, `style.html` (style guide), `STYLE.md` (tokens and GPUI recipe), `icon.svg`, `mark.svg`, `mark-dark.svg`, `mark-mono.svg`, `render/` (PNG of every state; `render/check/` holds scratch review sheets).

**States.** Open `onboarding.html#<flags>`, flags joined by `-`: `1 2 3`, `light dark`, `still`, `at-900` (a frame of the peel), `reduced`, `top side`, `spaces-on`, `accent-teal` (any of the eight), `picked importing done error`, `focus-next|back|skip|seg|switch|swatch|choose`, `end`. Example: `#2-dark-top-accent-maroon`. Keys: Left, Right, Enter, Esc.

**Changes from the prototype.**
- Screens 2 and 3 now use the app's own pairs and `ACCENT`; cobalt stays on screen 1.
- The eight real accents replace the prototype's five, behind a Spaces switch (off by default). Turning it on pre-selects Blue.
- The mock uses the real `frame_colours` tints.
- "Make default" is removed. The bookmark step has picked, importing, done and error states. The sample "214" is underlined and has a review note.
- Screen 1 copy is cut to two lines. The peel is drawn as paths: one 1.5 s pass, then the frame loop stops.
- `icon.svg`: the flap's pale end is darker (#B4C8FF) and its shade sharper, so the flap separates from the paper at 16 px.
- `mark-mono.svg`: a wider gap.
- New `mark-dark.svg`: cream on dark CHROME is 13.6:1.

**Weak points.**
- The light-mode tints are faithful but very faint.
- The mono mark's gap is still soft at 16 px.
- The dark fact cards use `CHROME`, not `NEUTRAL_CARD`, for contrast.
- Turning Spaces on pre-selects Blue, which is my call.
