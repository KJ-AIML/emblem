# 2026-12-30: split view is on by default (ADR-016)

The owner looked for split view in 0.1.14 and thought it was gone: it was behind its switch, off. They asked for it to be on from the start in the next version.

- `split_view` is the second name on `GRADUATED` (ADR-013's rule). A new profile has it on; an old one has it turned on once, and a later off stays off. A profile that had already turned the camera's switch off keeps that.
- `Flags::graduate` is a `match` now, and the test checks that each name turns on its own flag and no other.
- Tests that took `Flags::default()` for "split view off" say so now.

## Still open
- Windows: #102's keyboard rows, AltGr+N first (`windows-status.md`). To check before a Windows build with this default goes out.
