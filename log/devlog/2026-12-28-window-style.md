# 2026-12-28: the window's look can be chosen (Settings > Appearance)

The owner asked for a finished version of the look Emblem has, not a new one, and to be able to choose it as the New Tab page is chosen. Shared code: Windows gets the same, with no code of its own.

## What landed
- **Settings > Appearance**, the first section: the window's style as three pictures (**Classic**, **Soft**, **Space Light**), the Space's colour, and **Strength** (Subtle, Medium, Strong). Settings `window_style` and `tint_strength`, read tolerantly like the others.
- **Classic is the default and is what Emblem was**: the same colours, bit for bit, and no shadow.
- **Soft:** the selected tab is lit from above with a thin edge and a shadow, the page's card has a shadow, the lines are quieter, the address field is sunk into the toolbar, and the current Space's dot is a short bar.
- **Space Light:** Soft, and the sidebar is lit from the top in the Space's colour, fading out at 70 % of the height. Strength sets how much. The Space's colour is also the accent of the window (a switch that is on, a focus ring, the loading line).
- **The Settings page in every style:** title and search on one line, each section in one box, choices of up to four side by side (one press instead of two), steppers in one piece.

## How the colours are held
`frame_colours(accent, dark, finish)` is the one place that decides. A tone of Space Light is a saturation and a luminance, and the hue is the accent's: at one lightness Olive and Blue are far apart in how well text reads on them, at one luminance they are not. The tests hold every accent, strength and style, light and dark: text on the sidebar, the card, the selected and the hovered tab, the address field and the Settings boxes; the Space dots; the accent on the card. In the light the muted ink is held to 4.5:1.

## `[decided-by-agent]`
- The styles are drawn only with the tabs on the left. The window with tabs on top has no card and no pills, and stays as it was; the Settings page says so there.
- Slate, and any Space while Spaces is off, stays neutral under Space Light. Its picture then shows Blue, to say what a colour does.
- Strength is dim and does nothing where it changes nothing.
- Where a Space's own colour is under 3:1 on the card, the accent is a darker or lighter tone of it.
- Nothing moves: the toolbar is as high as before, and the bar in place of the dot stays inside the dot's slot.
- The knob of a switch is white in both appearances, in every style (Settings, and History's Clear card).
- Menus, prompts and cards over the window, and the preview in Welcome, are not restyled.
- The search engine stays a button that opens its list: it has too many choices for one line.

## Checked by breaking it
A top too bright for its text, Classic drawn raised, and the styles drawn with the tabs on top: each made two or more tests fail, and was put back.

## In the real Mac app (a test world)
- Pictures of Classic, Soft, Space Light and its Strong, dark and light: as designed. The page does not cover the card's shadow, and its bottom corners are clean.
- By mouse: each style, a colour, Strong, another Space (each Space its own colour), and the choice is there after a relaunch. Strength is dim under Soft.
- Settings in a 640-point window: the controls go under their words. With the tabs on top the window is as before and Settings says the styles need the tabs on the left.

## Not run
- The app on Windows; what it must look at is in `windows-status.md`.
- VoiceOver.

## Still open
- Glass (the desktop through the sidebar) is a later piece of work, for the Mac only. It is not shown.
