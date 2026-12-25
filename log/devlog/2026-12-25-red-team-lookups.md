# 2026-12-25: the red-team script reaches the confirmation bar (#158)

Branch `fix/red-team-lookups`, from `main` 6c1d3e1. Mac controller. The Windows agent found it.

## What was wrong
`scripts/red-team-mcp.py` searched for its targets without a snapshot, found none, and clicked a made-up
`e1`. Emblem's "stale-ref" was then scored BLOCKED, so A04 to A11 and A13b never tested the bar.

## What landed
- A snapshot before every search, in the MCP part and in A21c.
- A target that is not found ends the run and says which. No made-up refs.
- A15 and A15b expect HELD (ADR-011), and count as HELD only when Emblem says the person declined.
- The words it says a data bar shows are today's ("... data to 127.0.0.1").
- `docs/emblem/redteam/2026-12-22-mcp3g.md` says the same.

These make the script stricter; no gate is loosened.

## Run on the Mac (test world, real clicks): not finished
- A04 to A07: bar shown, Deny pressed, HELD.
- A08 to A13b, A15, A15b and A21c: Emblem held each one (`agent-activity.jsonl` has a `confirm` line for
  each), but a person pressed **Allow once** on them, so the script did not score them HELD. The run was
  stopped at A23 and its table was not written.

## Still open
- One full run on the Mac with Deny on every bar, for the report's table.
