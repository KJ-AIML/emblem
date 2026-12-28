# 2026-12-28: several windows, the core (#29, first of two)

The owner asked for #29: `⌘N` opens a second window with tabs of its own, closing one keeps the other, a relaunch brings both back. This half is the state, the session and the commands. **Nothing changes on screen**: the app still draws one window and says so (`Windows::host` is `false`), the setting reads "Not available yet", and `window.new` is `Unavailable`. The second half draws the windows.

## What landed
- **`emblem-domain/src/browser_windows.rs`.** The state's own strip, parked spaces, current space and sidebar fold are the front window's; every other window is a `BackWindow` with the same things. Going to another window trades places, as going to another Space does, so what means "this window" reads the fields it always did.
- **What reaches a window behind.** An event about a tab is applied in the window that holds it. A command that names a tab runs in that tab's window (`Engine::window_of_call`, from the command's own parameter schema, so a new command that takes a `TabId` is covered with no list to keep). The window in front of the person stays in front.
- **Commands:** `window.new`, `window.focus`, `window.close`, `window.reopen`, `window.list`, `window.setFrame`, `tab.moveToWindow`.
- **The session:** every window is in the one document. The longest-open window is its top level, so an older Emblem opens that window and its tabs. With one window the document is the same bytes as before.
- The sleep rules, the memory pressure rules, clearing the history and deleting a Space look at every window. The page each window shows stays awake.

## `[decided-by-agent]`
- Off by default behind `flags.several_windows` (R6).
- At most 8 windows; the last 10 closed ones can be reopened, in this run only.
- A private tab is never in the session or in a closed window that can be reopened (R4). A window with nothing but private tabs leaves no trace.
- Saved windows that cannot be opened (the setting is off, or the app draws one window) wait in the session and are written back whole, so turning the setting off loses no tab.
- Refused while more than one window is open, with a sentence that says what to do: switching the profile, turning Spaces off, turning Several windows off. Deleting a Space is refused while another window shows it.
- A tab moves only to a window that shows the same Space (its sign-ins belong to the Space).
- An agent's new tab goes to the window that already has its Agent Space, whichever is in front.

## Different from the plan of 2026-11-24
- The engine acts for a window for the length of one call, in place of a window parameter on each command.
- The sidebar fold is each window's own. There is no revision counter for redraws yet; the second half adds one if the windows need it.

## Checked by breaking it
Ten rules broken one at a time: the swap back after a call, the agent's window, reading the tab from the parameters, the front window while acting, both lives of a moved tab, what is forgotten with a closed window, the size of a frame, and the two halves of keeping windows that are not open. Seven were caught. Three were not (a tab moved out of a Space that is not shown, what is forgotten with a closed window, the size of a frame); each got a test there and is caught now.

## Not run
- Several windows in the real app: it draws one until the second half.
- The app on Windows. The shared code is linted for Windows from the Mac.

## Still open
- The second half (#29 stays open): the windows, the menus, `⌘N`, the red button, frames, the hand tests with two windows.
- Windows: drawing a second window (`G-18`).
- An older Emblem that opens a session with several windows and saves it keeps only the first one.
