# 2026-12-26: proposal, an agent may offer a file (ADR-014, Proposed)

## What landed
`docs/decisions/ADR-014-agent-file-upload.md`, status Proposed. No code.

An approved agent cannot attach a file, so a form with a required one stops there. The proposal: one command, always held, in Emblem's own bar with the full path and size; a list of places that are never offered; the bytes that were shown are the bytes that are sent; its own switch, off.

## `[decided-by-agent]`
- The advice to the owner is one folder the person picked, not any local file: no list knows every private file.
- The activity log would keep the number, size and extension of the files, not their names.

## Still open
- The owner accepts, changes or refuses it. Nothing is built before that.
- Decision 8's Mac side (answering the open panel) is from the documentation, not tried.
