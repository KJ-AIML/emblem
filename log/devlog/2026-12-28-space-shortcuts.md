# 2026-12-28: the New Tab page's shortcuts belong to each Space

The owner asked whether the shortcuts are the same in every Space. They were; the owner approved a set for each Space, starting from the one there is now, so nothing is lost. Shared code: Windows gets the same, with no code of its own.

## What landed
- **With Spaces on, the pinned shortcuts and the sites dismissed with × are the current Space's.** A Space with none of its own shows the shared set (`Settings::new_tab`, what everyone has today). The first change made in a Space copies that set into the Space and changes the copy. An emptied set stays empty.
- **With Spaces off, everything is as it was**, on the shared set.
- The background, the scrim, which tiles are shown, titles and density stay shared, and the most visited sites are the profile's. A private tab shows none (R4).
- Changing Space with a blank tab on screen changes the tiles at once. The Customize drawer says whose shortcuts these are, above the hidden sites and the add button.

## How it is held
- `Space::new_tab: Option<NewTabSites>`: `None` is "shows the shared ones", an empty set is a set. It goes with the Space when it is deleted, and with the profile. It is not written when there is none, so an old file and a new one with no own set are the same bytes. A value that cannot be read is no own set and costs nothing else in the list; the limits and the cleaning are those of the settings.
- `BrowserState::new_tab()` is the one place that decides what a Space shows. `window.setNewTab` (the window only, as before) is the one place that decides where a change goes. No command was added, so a script can do no more than before.

## `[decided-by-agent]`
- "Reset New Tab defaults" in a Space resets the shared look and empties this Space's shortcuts. The shared set and other Spaces keep theirs.
- × and then Undo leaves the Space with its own set, equal to the shared one: undoing a change does not join the shared set again. There is no button for that.
- The Undo pill goes when the Space changes, as it already did when the tab changed, so it can only act in the Space it was made in.
- Sets changed while Spaces was on are kept when Spaces is turned off, and come back when it is turned on. In between, the page shows the shared set, not Personal's.
- A new Space starts from the shared set, not from the Space it was made in.

## Checked by breaking it
No fallback to the shared set, an own set that starts without the shared pins, a change that reaches the shared set as well, and an emptied set that falls back: each made one or more tests fail in `emblem-engine` (`tests/spaces.rs`), the first and the last in `emblem-domain` too, and was put back.

## In the real Mac app (a test world, by mouse and keys)
- Two shortcuts pinned with Spaces off show in both Spaces after it is turned on. A third pinned in Work is only in Work, also after a relaunch.
- × in Work takes a shortcut from Work only; Undo puts it back; the Undo pill is gone in the other Space. Work emptied stays empty after leaving and coming back.
- A background chosen in Work is there in Personal too. A private tab in Work shows no shortcut. With Spaces off the first two are there.
- The drawer says "These shortcuts are only in Work." or "Shared shortcuts. Change one and Personal gets its own."

## Not run
- The app on Windows; what it must look at is in `windows-status.md`.
- A second profile and renaming a Space with the drawer open, by hand (the first has a test).

## Still open
- With Spaces on nothing changes the shared set any more; it is changed with Spaces off.
