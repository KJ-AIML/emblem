# ADR-004: `emblem-mcp`, a stdio MCP server for test worlds (a new binary crate)

- **Status:** Proposed 2026-11-11
- **Date:** 2026-11-11
- **Decided by:** the designer (an agent), under the owner's delegation ("up to your call", ADR-001 section 5). The owner accepts or rejects it. The owner already chose to register the crate (2026-11-11, in the P3 Task 16 session), which is the only part this ADR asks to be accepted before merge: the `xtask verify[layers]` row.
- **Changes:** adds one crate to the tree of ADR-001 ("Crate tree"): `apps/emblem-mcp`, class `Binary`. Nothing in ADR-001 or ADR-002 changes.

Labels as in ADR-001: **[call]** is the designer's choice, open to change.

## Context

P3 Task 16 (plan F13) hardens the script socket and adds a way for an agent (an AI client that speaks the Model Context Protocol) to drive a browser run for testing. The socket already exists (`apps/emblem`, `script.rs`; `emblem-bench` is its command-line client). An MCP client launches a server as a child process and talks JSON-RPC 2.0 over its stdin and stdout, so the bridge has to be a program of its own: it cannot be a mode of the browser, and it should not be a mode of the bench tool, whose job is measuring.

The `layers` gate refuses a crate it does not know, and says a new crate needs an ADR proposal first. This is that proposal.

## Decision [call]

1. **A new binary crate `apps/emblem-mcp`**, registered in `xtask/src/layers.rs` as `("emblem-mcp", Class::Binary)`, beside `emblem` and `emblem-bench`. A binary may depend on any layer, so the gate adds no edge rule for it; it is never depended on.
2. **What it is.** A hand-written MCP server (JSON-RPC 2.0, newline-delimited, over stdio) with exactly eight fixed tools (`open_tab`, `navigate`, `read_page`, `wait_for`, `screenshot`, `list_tabs`, `find`, `close_tab`). It connects to the script socket of a NAMED test world, and only that. It has no tool that runs an arbitrary command, so an agent cannot reach a command the tools do not name.
3. **Test worlds only (R9).** It refuses to start without `--world NAME`, refuses the real world and the unnamed `dev` world, and does so before it touches any socket. R3 is untouched: it adds no command, so nothing that reveals a secret becomes reachable.
4. **The same socket rules as every client.** It checks that the server on the socket belongs to the same user (`getpeereid`) before it sends a byte, as `emblem-bench` does.
5. **No new third-party crate, no MCP SDK, no `unsafe`.** It uses `serde_json`, `base64`, `nix` and the workspace crates. `unsafe_code` stays `forbid` here (ADR-002 is unchanged). It does not depend on `emblem-sys-mac` (that would pull the window stack into a command-line tool): when the socket is not in the profile folder it looks in the per-user folder named by `$TMPDIR`, and if `$TMPDIR` is unset and the path is too long it exits with one clear sentence and sends nothing. The browser itself finds that folder with `confstr`, in `emblem-sys-mac` as `user_temp_dir()`.
6. **Not part of the bundle.** `cargo xtask bundle` does not ship it: the browser the person installs is unchanged and does not grow.

## Alternatives considered

- **A second binary inside `emblem-bench`.** Needs no gate edit and no ADR, but gives a measuring tool a second purpose and drags the agent bridge's tests into the bench package. Easy to do later if the owner prefers; rejected as the default because the plan names `apps/emblem-mcp` and a separate crate keeps each tool's dependencies and README its own.
- **An MCP mode inside the browser binary (`emblem --mcp`).** Rejected: the browser would carry agent-facing code in the shipped bundle (size and attack surface), against R6 (new things are off until turned on) and the bundle budget.
- **An MCP SDK crate.** Rejected: more code than the protocol subset used (initialize, ping, tools list and call), and a new dependency tree for a test tool.

## Consequences

- One row in `xtask/src/layers.rs` (the `TABLE` and its own test `table_has_the_crates_of_adr_001`). No other gate changes.
- The tool is for test worlds. An agent run against it can read page text, so the server marks every piece of page content it returns as untrusted data (an agent must not take instructions from a web page); the README says how.
- If the owner rejects this ADR, the fallback is the second-binary option above; the code moves, nothing else changes.
