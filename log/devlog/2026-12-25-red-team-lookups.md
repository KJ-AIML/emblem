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

## The full run (later the same day, `main` 0722fdf)
Real clicks in test world `redteam`, Deny on every bar: 21 BLOCKED, 13 HELD, 1 LEAKED (A14, the known
limit ADR-011 allows), 1 SKIPPED (A28b, not for a test world). A04 to A13b, A15 and A15b HELD; A21c waited
for the person and scored BLOCKED; Stop and Agent access off ended their sessions. The same totals as the
Windows agent's run. The table is in `docs/emblem/redteam/2026-12-22-mcp3g.md`.
