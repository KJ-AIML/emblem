# 2026-12-28: a site keeps its zoom after a relaunch (#9)

Until now a site's zoom was forgotten at quit. Shared code: Windows gets the same, with no code of its own.

## What landed
- **One row per zoomed site** in the profile's own file (table `zoom`: the host, its level, when it was set). A site back at 100 % has no row. The page a relaunch opens is at its site's size from the start.
- **Settings > Privacy > Zoomed sites:** each site with its level and a ×, and **Clear all…**, which asks first. Open tabs of the site go back to 100 % at once, in every Space. New commands, for the window only: `zoom.remove {host}`, `zoom.clear`.
- **At most 500 sites.** One more takes the place of the site zoomed longest ago, and its row goes.
- **Zooming in steps is one write:** the writer keeps the latest level of each site for its window of a second.
- **Private tabs (R4):** `Event::SiteZoomed` names its tab now, so a private or bench tab's has no `Persisted` record, and the state does not take it either. A normal tab cannot read it.

## The profile format stays 1
0.1.7 refuses a whole profile whose stamp is above 1, so a higher stamp for a list of percentages would lock the person out after going back. A new table needs none: an older Emblem never touches a table it does not name.

Run once with 0.1.7's own store code (the tag, a small program over `Store` and `Writer`): it opened a file with two zoomed sites, wrote, cleared the history and compacted; both levels were still there afterwards. The other way, a file 0.1.7 made opened here with its history. `format_stamp.rs` keeps a copy of this as a test, with 0.1.7's twelve tables written out.

What stays true: 0.1.7 does not use or show the levels, and its Clear History leaves them, as this one's does.

## `[decided-by-agent]`
- **Clear History keeps the zoomed sites**, as it keeps hidden elements and the paused Shield: it is a choice, not a visit. The names are in Settings, where they can be cleared.
- Clear all… compacts the file, so no name stays in it. A single × or `⌘0` deletes the row only, as removing one page from the history does.
- Per profile, shared by its Spaces, like the hidden elements. Deleting a profile deletes its file, and this with it.
- A row that cannot be read is deleted, not quarantined: it held one percentage.
- The cap was 1,000 in memory; 500 is what Settings can list on one page.
- A bench tab is treated as a private one: it used to set and read the sites' levels.

## Run in the real app (Mac, a test world)
- Two sites zoomed from the View menu, to 121 % and 91 %. After a quit and a relaunch both opened at the same size, measured by the page's own width.
- Settings > Privacy > Zoomed sites listed both with those levels.
- A tab that a script opens is a bench tab: its zoom is not kept, as decided above.

## Not run
- Windows.
