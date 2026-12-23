# 2026-12-23: the script socket on Windows is a named pipe (MCP 3h step 1, #136)

Branch `win/136-script-pipe`, from `main` 90cee2f. Windows agent.

## What landed
- `emblem_sys_win::pipe`: `PipeListener` and `PipeStream`, with the calls of `UnixListener` and
  `UnixStream` that Emblem uses. Overlapped, because a synchronous pipe handle makes a write wait for
  a read that is waiting for the peer.
- `apps/emblem/src/script_transport.rs`: one trait, `Transport` (address, bind, next, end, who is the
  peer), with a Unix and a pipe body. `script.rs` has no OS branch left outside its tests.
- `emblem-bench` and `emblem-mcp` connect to `\\.\pipe\emblem-<world>` (`\\.\pipe\emblem` for the real
  profile, which opens only with Settings › Agent access or the script switch on, as on the Mac).
- OS branches in shared code: 132 fewer in the files that had them; 24 more in the new ones and in
  `emblem-mcp`'s tests (`parity-sites.txt`).

## Who may connect
- The pipe's DACL has one entry, the user running Emblem, and a medium integrity label. Windows
  checks both when a client opens the pipe. A test reads them back from Windows.
- Clients on other machines are rejected, and a server cannot act as the client
  (`SECURITY_IDENTIFICATION`).
- A client checks the pipe's owner before it sends a byte: pipe names are the whole machine's, so
  another user can take the name first, but cannot make us its owner.

## Tests
- The socket tests of `script.rs` (caps, byte budgets, backpressure, closing) now run on both systems,
  over a real pipe here. Seven tests of what only a socket file has (its mode, folder and removal,
  a half-close) stay Unix-only; the pipe has one of its own.
- `emblem-mcp` 58 and `emblem-bench` 7 unit tests run on Windows for the first time, and 4 of the 6
  `stdio` tests that run the real binary.
- Live, debug build, test world `qa136`: `open`, `wait`, `text`, `shot`, `probe`, an unknown command
  (exit 1), a world that is not running (exit 2); `list_tabs` and `read_page` through `emblem-mcp`.
- Release size: `emblem-mcp.exe` 672,768 bytes, `emblem-bench.exe` 278,528: GPUI, a dependency of
  `emblem-sys-win`, is not in them.

## Gates
fmt, clippy and deny are clean; `cargo xtask verify` OK: 3,231 tests passed, 0 failed, 26 ignored.

## Mac
Not run: this PC cannot build the Mac app. `cargo check --target aarch64-apple-darwin` passes for
`emblem-mcp` and `emblem-bench` with their tests, and for `script.rs` and `script_transport.rs` in a
stub crate (without their tests).

## [decided-by-agent]
- The clients depend on `emblem-sys-win` rather than on a new pipe crate (the layers gate allows it for
  binaries, and a new crate needs an ADR).
- A second Emblem of the same world does not take the pipe over; the Mac replaces the socket's file.
- `script_pipe_name` is in `emblem-store`, next to the socket's rule, so the app and clients share it.

## Still open
- 3h steps 2 to 5. Until then, on Windows: the approval bar says the program is unknown, a lock or a
  sleep does not end a session, and a held call on a high-risk site is always declined.
- `page.screenshot` of a tab that is not on screen gives a 1 x 1 picture; on the Mac it fails.
- `scripts/try-agent-*.py` and `red-team-mcp.py` open a Unix socket. `scripts/**` is a gate path, so
  the owner or the Mac controller has to port them for step 5.
- `emblem-mcp`'s instructions to the agent still call Emblem "a macOS browser" (shared text).
