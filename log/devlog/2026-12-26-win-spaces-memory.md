# 2026-12-26: memory of Spaces on Windows, measured before anything is changed (#114, step 1)

## What landed
- `tools/bench-compare-win/`: `spaces_memory.py` (one launch, or whole rounds), `fixtures.py` (seeded pages), `winproc.py` (Job Object and counters), `summarize.py` (tables), `signals.py` (which keep-awake signals work), with the raw data of this run.
- `docs/emblem/benchmarks/windows-2026-12-26.md`: the results. No app code changed, on either platform.

## Numbers
- 20 pages, 7 rounds, 120 to 150 s after the last switch: private working set Emblem 478 MiB (467 to 484), Edge 724 (718 to 742); commit Emblem 1,388 (1,338 to 1,395), Edge 1,242 (1,206 to 1,251).
- Signals: a dialog, a keep-awake site and a video floated by Emblem keep a tab awake. Sound, camera and microphone, a call, typed text and a video floated by the page do not. A download goes on while its tab sleeps.

## `[decided-by-agent]`
- Python instead of the PowerShell of run 1: one process samples, serves the pages and times them on one clock.
- The window stays over the others: a covered page stops drawing, and that would be measured instead.
- A run is thrown away when the browser ends, the screen locks or the window changes size. The limit on other programs' CPU was off for this run and the load is recorded: the PC was in use.
- Names of the person's other programs are not written to the data.

## Still open
- 8 and 17 minutes, the two-page control, the video case and the return to a group: put off to step 4 by the owner.
- `Event::TabHold` has no sender. Before change A: send it (sound, capture and calls, unsent text) or leave those pages out, and see a video the page floats itself. By the source the Mac lacks the first too.
- Screen sharing as a signal: not tested.
