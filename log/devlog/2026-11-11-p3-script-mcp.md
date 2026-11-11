# 2026-11-11: script surface hardening and `emblem-mcp` (P3 Task 16, F13)

P2's deferred items on the script socket, and the MCP server for agents. The socket was already
the one way tests and benches drive a test world; this makes it safe to leave on, and adds a
second client of it for agents.

## What landed

- **Where the socket may go (F1).** `emblem_sys_mac::user_temp_dir()` asks the system for the
  per-user temporary folder (`confstr(_CS_DARWIN_USER_TEMP_DIR)`: one `unsafe` call with a
  `// SAFETY:` line, size first, NUL and UTF-8 and absoluteness checked, `None` for anything else).
  `emblem_store::socket_tmp_dir` is the decision: `$TMPDIR` when it is set to an absolute path, else
  the system's folder, else none. **Never `/tmp`**: the standard library answers `/tmp` when
  `$TMPDIR` is unset, which is a folder everyone can write, and the app used to bind there. When
  the socket goes in that folder (the profile path is too long for `sun_path`) the folder must be a
  real folder, not a link, ours, mode exactly `0700` (`emblem_store::check_socket_dir`, a pure
  decision over `lstat`'s answer); else no socket is opened and the reason is logged. The profile
  folder's own rules stand. `emblem-bench` and `emblem-mcp` find the socket by the same rule
  (`client_socket_path`).
- **The client checks the server (F2).** `emblem-bench`'s `Conn::open` reads the server's uid
  with `getpeereid` and refuses one that is not ours before it sends a byte (a socket planted at
  the expected path never gets a command or a page's text). `emblem-mcp` does the same. The check is
  duplicated (about ten lines each, own tests), not shared: no crate below the apps fits it.
- **Caps (F3).** At most 16 connections: the 17th gets one `busy` line and is closed, its reader
  never starts. The count is a `Slot` that both of a connection's threads hold, so it is given back
  when the last ends, whichever way (client close, mid-line close, oversize line, browser gone,
  spawn failure). At most 256 requests wait for an answer: the 257th is answered `busy` before its
  command runs. New `ErrorCode::Busy` (`"busy"`); `notice::generic` got its sentence.
- **Replies are never evicted (F4).** The engine's answers wait in `replies::Replies`: the window
  takes its own by id from a ring of at most 256 (as before, the oldest goes first); the router
  *claims* the id of each request it parks, right after `execute` returned it, and from then on the
  answer goes straight to the router's inbox when it lands. An answer that landed before `execute`
  returned is found in the ring at the claim and the `Pending` becomes its `Ready`.
- **A closed connection drops what it parked (F5).** The reader tells the router when it ends
  (`Event::Closed`, in order after its last request, also when the thread unwinds). The router
  drops that connection's parked requests; the commands keep running in the engine and their late
  answers find nothing. **They still count toward the 256** until the answer lands or 11 minutes
  pass (longer than any wait the engine allows): otherwise a client could pile up engine waits by
  reconnecting. This goes one step past the brief; `Router::parked()` goes down as asked,
  `Router::outstanding()` is what the cap counts.
- **`tab.move` on a real world (F6).** A script counts the visible tabs only, for the tab and
  for `to`; the tab lands right before the visible tab that is to follow it (right after the last
  one at the end), and a move that changes nothing a script can see changes nothing at all (it
  does not slide a tab past a private one). Private ids are `NotFound` with the same words as an id
  that was never there. **The hint that remains:** tab ids are sequential and one is used for
  every tab, private or not, so a script that opens a tab and sees a jump in ids learns that
  something else was opened in between. Known, accepted, documented in `cmds/tab.rs`.
- **The listing is honest (F7).** `Engine::list(Script)` on a real world leaves out every command
  that says "only in a test world" (the 14 `*ForTest` commands); test worlds list them. No gate
  needed a change (`commands-complete` reads the registry, not the listing).
- **`emblem-mcp` (F8).** A new app crate: JSON-RPC 2.0 over stdio by hand, eight tools, no SDK, no
  async runtime, no network. See `apps/emblem-mcp/README.md`; the mapping from tool to command, the
  limits and the untrusted-content marker are there and in the crate's module docs.

## What the real `confstr` returned, and `$TMPDIR` for an app

On this machine `emblem_sys_mac::user_temp_dir()` returns the per-user folder under `/var/folders`
(written with a trailing slash): a real folder, owned by the user running Emblem, mode `0700`, the
same folder `$TMPDIR` names in a shell (a test pins that `check_socket_dir` accepts it). `$TMPDIR` is
set for a GUI-launched app: the ad-hoc `dist/Emblem.app` started with `open -n` (a test world) had
`TMPDIR=/var/folders/<xx>/<yyyy>/T/` in its environment, though `launchctl getenv TMPDIR` is empty
(it is given to each process, not kept in the user session's environment). So the app normally has
it; the fallback is for a process started with a bare environment (an agent host that passes only
`HOME` and `PATH`: `emblem-mcp`'s own case), and for `emblem-bench` run from such a host.

**A bug the tests found in my own first version:** `lstat` follows a link when the path ends in a
slash, and the system writes the per-user folder with one, so a link to a good folder was accepted
when written `link/`. `check_socket_dir` now looks at the path without its trailing slash
(`fallback_dir_must_be_ours_0700` has the row, red before the fix).

## Decided by agent

- `[decided-by-agent]` **`busy` is an `ErrorCode`**, not a string the socket makes up: it is on the
  wire as `{"id": null | <request id>, "err": {"code": "busy", "message": ...}}`. Adding it needed
  one arm in `notice::generic` and the code tables of `emblem-primitives`; no gate.
- `[decided-by-agent]` **The cap counts orphans** (above).
- `[decided-by-agent]` **A client that half-closes loses its waiting requests.** Dropping parked
  requests when the reader ends is what the brief asks for, and a reader cannot tell a closed
  socket from a client that only shut its writing side. A one-shot `nc -U` that sends a command which
  waits and then closes its writing side gets no answer (answers that were ready are still written).
  `emblem-bench`, `emblem-mcp` and `xtask bench` keep the connection open.
- `[decided-by-agent]` **`screenshot` selects the tab first** (`tab.select`, then up to three
  tries). The app can only picture a page that is on screen; a tab opened with `open_tab` is a
  background tab and its picture fails with `web-engine: screenshot failed` (found by running it; the
  same limit the script-socket devlog recorded). There is no tool to select a tab, so without this an
  agent could only picture the tab that was selected already. It is the one command outside the
  brief's list; it exists on the script surface, no surface was added.
- `[decided-by-agent]` **`wait_for` has no condition**, only `timeout_ms`: `tab.wait` waits for the
  load and there is no other wait to map a condition to. **`find` returns counts, not text**: that is
  all `page.find` answers.
- `[decided-by-agent]` ~~`emblem-bench` and `emblem-mcp` depend on `emblem-sys-mac`~~ **Superseded by the
  review round below:** they do not. (The first version measured +52 KB and +1 ms on the bench binary
  and missed that it also linked GPUI and AppKit into both CLIs.)
- `[decided-by-agent]` The MCP server is lenient about order (`tools/call` before `initialize`
  works), answers the client's protocol version when it is one of 2025-06-18, 2025-03-26, 2024-11-05
  (else 2025-06-18), and treats invalid *arguments* as `-32602` (the 2025-06-18 text) and a refused
  address or a private tab as a tool error.

## Numbers

- `cargo test --workspace`: **1,636 to 1,701 passed** (0 failed), **98 to 100 ignored** (the two live
  tests of `emblem-mcp`, run for real). New: `emblem-mcp` 33 unit + 4 over its stdio (the binary),
  `emblem` 198 to 215 (router, caps, replies, fallback folder), `emblem-store` +4, `emblem-sys-mac`
  +4, engine `tests/cmds.rs` +2, `emblem-bench` +1.
- `cargo clippy --workspace --all-targets -- -D warnings` clean; `cargo xtask verify --only` each of
  `never-abort`, `purity`, `unsafe`, `commands-complete` (80 commands) ok; `cargo deny check licenses
  bans` ok; notices current (no third-party crate added). The `layers` gate fails on one finding:
  `emblem-mcp: unknown workspace crate` (see Still open).
- `cargo xtask bundle`: 16,042,590 to 16,059,262 bytes (+16,672; 15.32 MiB of 20); `emblem-mcp` is
  not in it.
- `cargo xtask bench daily`, once: checks 1 to 8 pass. Check 9 fails: demo-local's runs 1 and 3 read
  cold start 351 and 350 ms, own 91.05 and 90.86 MB, total 147.46 and 147.43 MB, idle CPU 0.076 and
  0.087 % (the same as the Task 15 baseline: footprint over its P2 limit on this machine), and **run 2
  did not run: its WindowServer pre-step (`emblem-sys-mac --test window`) failed with the main window not
  key** (focus taken by something else at that moment). The same suite passed in the other two runs,
  and four times standalone straight after. Nothing in this task touches that code (sys-mac got one new
  module).
- Idle: nothing in the app runs when the socket is off; with it on, the caps are O(1) checks and a
  closed connection costs O(waiting requests) once. No timer was added: a request waits on the engine's
  own timers, and the router wakes only when an answer or a request comes. Idle CPU in the daily bench
  is 0.087 % (budget 0.5).
- Mutations: 53 applied one at a time and reverted byte for byte, 46 killed by a test that failed. Two
  did not compile and were redone as another text (killed); one removed a guard that was redundant
  (an empty `$TMPDIR` is not absolute either, so the guard was dropped from the code); three first
  survived because a test was weak (confstr's size changing between the two calls, an unpinned tab
  asked for the first place when it is there, the batch refusal's wording) and were killed once the test
  was strengthened; one (an oversize line kept in one buffer before it is dropped) is equivalent in
  effect: the line is refused and dropped either way. The list is in the report.

## Still open

- Not driven by a real agent client: the MCP server was driven by its own tests and a hand-written
  stdio client (and, in the ignored live test, against a real test world), not by Claude Code or any
  other host.
- A foreign-owned fallback folder cannot be made without root, so that row is a table over the pure
  decision; the real call is tested on folders this test makes (mode, link, wrong expected uid).
- `xtask bench` still derives the socket path with `std::env::temp_dir()` and connects without a peer
  check (gate files, not edited): it agrees with the app whenever `$TMPDIR` is set, which it is for
  anything started from a shell.
- `emblem-mcp` is registered in the layers gate (commit `170374d`, with ADR-004 as Proposed). ADR-004
  point 5 still says the server finds the per-user folder through `user_temp_dir()`; after the review
  round it does not (it uses `$TMPDIR` and says what to set): the owner's sentence to change.
- A reader waiting at the in-flight cap notices a client that closed only when an answer for it is
  written or freed (no polling, no `poll(2)`): at the latest when the engine's longest wait (ten
  minutes) ends.

## Review round 1 (`fix: script hardening review round 1`)

An Opus reviewer read `1abad24` and returned CHANGES REQUIRED: no Critical, three Important, nine
Minor. All are closed, each with a test that failed first (the failing runs are in the report,
`task-16-report.md`, "Fix round 1"). The tree also had one flaky test of mine, found by `cargo xtask
verify` once the crate was registered.

- **The flaky test was a real bug (`link.rs`).** `no_server_is_not_running_and_the_server_is_found_when_it_comes`
  failed about 6 % of the time under load (58 of 900 runs) with `Closed` where the answer `"up"` was
  expected. The fake server answered and closed; macOS then refuses `setsockopt(SO_RCVTIMEO)` on a
  socket whose peer has closed (`EINVAL`), which the client took for "closed" and dropped an answer that
  was already written and readable. That is also the `busy` line of a refused connection, which would
  have come back as `Closed`. Now a read on such a socket is done without waiting (it cannot block: the
  peer is gone), and a connection kept from the last call that the server has since closed is replaced
  once, when found dead before the request left. Tests: the reproduction made deterministic (the server
  is gone before the read; red before the fix), and a server that closes after every answer. 900 runs of
  the link tests under 12 CPU burners and 6 parallel lanes: 0 failures; 651 runs of the whole crate's
  tests beside the workspace run: 0 failures.
- **I1: a client could grow the browser's memory without bound** (50,000 requests of 2 KB, never read:
  +281 MB). Now one connection has at most 64 requests in flight (its reader stops reading at that
  many: the client's writes wait), at most 128 answers wait for its writer, the main thread puts an
  answer there with `try_send` and never waits, and a full queue closes the connection. So the events
  queue holds at most 16 x 64 requests (each at most 1 MiB, a few hundred bytes in practice) and the
  writer queues at most 16 x 128 lines, **and at most 4 MiB per connection and 16 MiB for the whole
  process in bytes** (added in round 2: a line limit alone is no memory bound when an answer is a
  page's text). One connection parks at most 64 requests; one client over several connections can still
  fill the global 256 (same user, accepted, in the module docs). The old "events channel is unbounded"
  Still-open item is gone. Tests: the reader stops at the cap and goes on when answers are written; a
  reader waiting at the cap is woken by a close and by an answer; a flood of 50,000 requests never read
  is closed after a few hundred runs while another client is answered; the main thread never waits.
- **I2: the CLIs linked GPUI and AppKit for one `confstr` call.** `emblem-bench` and `emblem-mcp` no
  longer depend on `emblem-sys-mac`. They find the socket in the profile folder, or in the folder
  `$TMPDIR` names when the profile path is too long; with no usable `$TMPDIR` in that rare case they say
  `set TMPDIR to the folder Emblem uses (it logs "script socket: <path>" when it starts; on this Mac
  "getconf DARWIN_USER_TEMP_DIR" prints it)` and send nothing (the bench exits 2, the MCP server exits 2
  before it reads a message). The app keeps `user_temp_dir()`. `cargo tree -e normal` is 193 and 192
  lines with no gpui or objc2 (it was 628); `otool -L` lists only `libSystem` and `libiconv`.
  **The first version's "+52 KB, +1 ms" claim is superseded**: it missed what linking the window stack
  meant. The stdio-test and the live test no longer use `user_temp_dir`.
- **I3: the stdin reader's bound had no test.** `rpc::read_line` now fills a buffer the caller owns, so
  what it holds is observable; a test reads a line of 64 MiB (made on the fly) through the real limit
  and asserts the buffer's capacity stays within twice `MAX_LINE + 1`, that nothing of the dropped line
  is kept, that all of it was taken off the input, and that the next line is answered. The reviewer's
  mutation (hold the line) is killed. Measured on the real debug binary, one 200 MB line then a ping:
  **3.3 MB** maximum resident (the mutated reader: 195.1 MB).
- **Minor.** The claims the host holds for the router are bounded (oldest let go beyond 256);
  a non-UTF-8 argument exits 64 with one line instead of panicking (`args_os`); the screenshot image
  comes after a text block that says it is untrusted page content; the app glue is a seam
  (`script::Hosted` over `script::Runs`, which the browser implements) tested with a real engine and a
  real host and no window; the web engine's error text no longer reaches the agent (the code and a fixed
  sentence only); `https://user@host/` style addresses are refused; `--help` prints on stderr. The README
  says that a call that timed out may still run in Emblem, and says what the screenshot marker is.

Numbers after the round: `cargo test --workspace --locked` 1,701 to **1,716 passed**, 0 failed, 100
ignored (+15: `emblem` 215 to 223, `emblem-mcp` 33 to 38 and its stdio tests 4 to 5, `emblem-bench` 7 to 8;
the store's client test changed, not added); `scripts/ci-local.sh` ok end to end (layers, never-abort,
purity, unsafe, tests, commands-complete 80, deny, notices); bundle 16,059,278 bytes (+16 on the first
commit); the two live `emblem-mcp` tests pass after the bundle; `bench daily`, once: checks 1 to 8
pass, check 9 fails only on own and total footprint as on the baseline (cold 348, own 90.99, total
147.44 MB, idle 0.071 %), and the sys-mac window pre-step did not flake this time. Mutations: 14 more
applied (and the I1 ones rerun after the tests were hardened), all killed.

## Review round 2 (`fix: script hardening review round 2`)

The re-review of round 1 approved it (no Critical, no Important) with two Minor findings, both taken.

- **n1: the writer queue was capped in lines, not bytes.** An answer is as long as the page's text
  (`page.text` is not capped by the engine), so 128 queued answers of a 1.08 MB page pinned about
  234 MB per connection that never reads (the reviewer measured +234 MB for one, +793 MB for four, so
  about 3 GB for 16, and 20 GB for a 10 MB page). Now every answer is charged to its connection and to
  the process when it is queued and given back exactly once when it is dropped (after its write, with
  the queue when the connection ends, or when the queue refuses it: the charge is on the `Queued` line
  itself, so no exit path can forget it). Budgets: **4 MiB per connection (`MAX_QUEUED_BYTES`), 16 MiB
  for the process (`MAX_QUEUED_BYTES_ALL`)**. An answer that would pass either closes its connection
  exactly as a full queue does (same path: socket shut down, reader and writer end, the connection's
  place and the router's parked requests are given back); an answer that is the only thing queued for
  its connection is accepted whatever its size, so one big `page.text` still reaches a client that
  reads (tested with 17 MiB, bigger than both budgets, and four 1 MiB answers asked together). The main
  thread still never waits: the charge is two atomic adds, the queue `try_send`. Worst case, in the
  module docs: per connection 4 MiB (or the one answer that was alone, if bigger); for the process 16 MiB
  plus one such answer per connection, so 16 x the page's text on top: 17 MB for a 1 MB page, 160 MB
  for a 10 MB one, where it was 3 GB and 20 GB. The `Charge` is released by `Drop` and never goes below
  zero (`saturating`), so a double release or a missed one shows as a wrong count in the tests.
  **Measured on the real browser** (debug build, test world `t16n1`, a loopback page of 1,083,877 bytes,
  `page.text` 1,081,992 bytes, 4 connections each writing 400 `page.text` requests and never reading):
  RSS 133.1 MB before, **peak 151.2 MB (+18.0 MB)**, 150.2 MB after, each connection closed by the
  budget (log: "an answer of 1082005 bytes would pass the 4194304 byte budget"); one connection +6.1 MB.
  The 351d1d2 numbers on the same page: +234 MB for one connection, +793 MB for four (peak 1,120 MB).
  A second never-reading flood of the same 4 connections on the warmed-up process added +1.4 and
  +1.7 MB.
- **A different amplification that is still there, found while measuring** (not changed: it is the
  router's cap of 256 waiting requests times the size of an answer, not a queue): 16 connections that
  reconnect for 20 seconds asking for `page.text` (1.6 million requests; the router answers `busy` to
  nearly all of them) took the browser from 155 MB to 671 MB the first time and +44 MB the second time
  (then flat: 715 to 732 MB). Up to 256 evaluations of a 1 MB page can be waiting at once, each result a
  string in the app before it is an answer. A page's text is the only unbounded answer there is.
- **n2: "Emblem is not running" for a `TMPDIR` that differs from the browser's.** With the socket in the
  per-user temporary folder (the profile path was too long) and a server whose `TMPDIR` names another
  folder, the tool said to start a browser that was already running and did not say where it had
  looked. The error now names the path it tried and, when that path is in the temporary folder, says
  that this server looks in its own `TMPDIR`, which must be the same folder as the browser's, and which
  folder to set (the one Emblem logs). The README says it too. Tests: a socket in the profile folder
  (the path is named, no `TMPDIR` talk) and one in the temporary folder (the path, `TMPDIR`, "same
  folder"; other errors do not carry the clause).
- Tests (all failed first, as compile errors against the missing `Queued`, budgets and `detached_with`,
  and the old message): charge and release exact at every step with two connections on one process
  counter; refused over a budget unless alone, the refused line leaving no charge; an answer over the
  budget closes like a full queue and everything queued is given back when dropped; one connection that
  never reads is closed at its budget (peak <= budget + one answer); 12 connections that never read,
  their requests queued side by side while the main thread is held, stay under the process budget plus
  one answer each, where 12 x 64 MiB was possible; a reading client gets a 17 MiB answer and four
  pipelined ones; the count returns to zero after a client that read and closed, one that closed with
  answers queued, and the budget closing. Mutations (all killed): per-connection check removed,
  process check removed (killed by the multi-connection flood as well as the unit test, after the
  harness was made to interleave the connections), both removed, bytes not given back, given back twice,
  the alone exception removed, a refused charge left in place, an over-budget answer not closing, the
  `TMPDIR` clause removed, the path not named.

