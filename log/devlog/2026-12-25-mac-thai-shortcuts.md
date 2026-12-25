# Mac shortcuts with the Thai layout (#149)

#76 fixed the digit and punctuation shortcuts on Windows with the Thai layout; nobody had checked the
Mac. Checked now, on macOS 27.2.1 with a debug build of 0722fdf: **all of them work, no code change.**

## What was run

- **The names of the keys.** GPUI on the Mac names a key by what the layout gives with Command held
  (`gpui_macos/src/events.rs`). Read from the two layouts, 47 keys with Command, Shift-Command and
  Control get the same name in ABC and Thai, all 141 of them. On Windows the names differed.
- **The app, in test worlds.** Key presses sent to the app, by key code, with ABC, Thai, ABC and Thai
  again and no restart between them, from a page and from the address field: tabs 1 to 9, Spaces 1 to 9,
  previous and next tab, back and forward, zoom, stop, Settings, new and close tab. Command-L from a
  page. Plain typing gave Thai in a page and in the address field.

## Limits

The presses went to the app's process, so a shortcut macOS takes for itself first would not show up.
Mission Control's own Control-1 to Control-9 were at their default (off) on this Mac.

## What the script got wrong first

Two rows came out bad in the U.S. layout too, and both were the script's mistakes: it expected the wrong
page behind Back on the first pass, and `tab.new` opens a tab without selecting it, so every new Space
showed an empty tab and could not be told from the next.
