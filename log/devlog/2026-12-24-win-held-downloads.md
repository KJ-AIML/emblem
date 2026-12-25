# 2026-12-24: a program SmartScreen holds says so, and Edge asks about it (#84)

Branch `fix/win-smartscreen-held`, from `main` 9f2feb5. The owner's decision on #84 (2026-12-24): SmartScreen stays on, the row is honest, and Keep is Edge's own.

It replaces an earlier, never pushed version (`fix/win-held-exe-downloads`) whose Keep renamed the file out of WebView2's reach. That answered SmartScreen on Edge's behalf; this one never does.

## Why the panel looked impossible
`OpenDefaultDownloadDialog` does open Edge's panel when the page is on screen. It was empty because Emblem marks every download `Handled`, and the panel lists only downloads that are not.

## Landed
- `downloads::keep` (pure): `is_program` (the file's ending) and `is_held` (every byte, no end).
- A program is not `Handled`. Edge then opens its panel by itself; the view closes it at once unless the person asked (`IsDefaultDownloadDialogOpenChanged`). Every other download is as before.
- A running download is looked at every 3 s; complete at two looks in a row means held. WebView2 has no event for it. No timer runs with no download.
- The row: **"Held by Windows SmartScreen"**, why, and
  - **Keep…** (`download.keep`): the download's tab comes to the front and Edge's panel opens there. In it: More actions, Keep, then the arrow by Delete, Keep anyway;
  - **Open in Microsoft Edge** (`download.openInEdge`) when the panel can't show: the tab is closed, or 16 tries over 8 s showed nothing;
  - **Delete** (`download.cancel`).
- Both commands are UI only: no agent and no script.

## Asked on #84
- **`Zone.Identifier`:** a held file carries it (`ZoneId=3`, the address and the page). After **Keep anyway** Edge itself takes it off and leaves its own `SmartScreen` stream, so Windows does not ask again when the program is opened. Emblem does not put it back.
- **A normal quit** deletes a held file, as a forced one does. The row says so.

## [decided-by-agent]
- The list of program endings (24). A held file with another ending gets the Edge button.
- A private download is never offered to Edge, which would write its address to its history (R4).
- The hold is a field of the row, not a new state, so an older Emblem still reads the list. It is never written, and a held download does not count as running (the taskbar).
- Edge's removal of the mark stays as Edge does it: the person confirmed twice.
- A held row has no **Remove**: it would delete the file, as **Delete** says it does.

## The Mac
WebKit does not hold files: `DownloadHeld` is never sent and `AskToKeep` does nothing. macOS asks when the app is opened. Not run on a Mac here; CI compiles it.

## Checked
- Live test `an_unknown_program_is_held_and_edge_asks` (13 checks): held; the panel is closed until asked, then open; Delete while it is open; a program from a window that only downloads; a page off screen answers `tab: None`; a normal quit removes the file.
- The real app, debug build, test world, a made-up unsigned 300 KB `.exe` from a local server (as `127.0.0.1` and as a public-looking host name). Clicks were posted to the windows, not made with a mouse:
  - **Keep…**, then Edge's Keep and Keep anyway, twice: Done, the file whole, still there after a normal quit;
  - no answer: gone after a normal quit, the row says Failed at the next start;
  - the tab closed: **Open in Microsoft Edge**, which hands over the address (a test world only logs it, so Edge itself was not opened);
  - **Delete**: gone at once.
- All five live download tests: 79 checks, 0 failed.
- `scripts/ci-local.ps1` ok: 3,243 passed, 0 failed, 29 ignored; 154 commands; `parity ok (172 OS branches in 33 files, 42 registry entries)`.

## Still open
- A download whose server gives no size can't be told from one still running, so its hold is not seen.
- Edge's panel may show for a moment before it is closed.
- The row's line is in the red of a failed row; it should be the amber of #147 once that is merged.
