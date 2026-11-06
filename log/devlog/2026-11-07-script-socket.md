# 2026-11-07: the script socket and `emblem-bench` (F13, R9)

Task 18 of the P0 to P2 plan. A running Emblem in a test world can now be driven from outside: `apps/emblem/src/script.rs` serves `<profile>/script.sock`, and `emblem-bench` is a real CLI on it. Task 19's memory demo builds on both.

## What landed

- **`apps/emblem/src/script.rs`** (new):
  - `allowed(world, script_socket)`: R9. A test world always; the real world only with `settings.script_socket`. Otherwise no file is created.
  - `bind` removes a stale file, binds, and sets mode `0600`. `serve` starts one accept thread that blocks in `accept`.
  - Each connection's peer uid is checked with `nix::unistd::getpeereid`. A different uid, or a failed check, closes the connection before anything is read.
  - Per connection, a reader thread parses newline-delimited JSON (lines capped at 1 MiB) and a writer thread drains a `std::sync::mpsc` channel.
  - `Router` + `Target` hold the main thread's logic: a `Ready` is answered at once, a `Pending(id)` is parked until the host holds the reply. GPUI is not needed to test it.
  - `Responder` answers `internal` if it is dropped unanswered, so a client never waits for ever.
- **`apps/emblem/src/app.rs`:**
  - `Browser::serve_script` spawns one task over `futures::stream::select(requests, replies_landed)`. Each wake runs the router inside `with_weak_browser`: `handle` runs `Engine::execute` with `Call::script()` through `Browser::run`, and `drain` answers parked requests.
  - `Browser::shutdown` removes the socket file.
- **`apps/emblem/src/wiring.rs`:**
  - `AppHost::take_reply(id)`.
  - `AppHost::notify_replies(tx)`: each `Host::reply` also sends `()`, which wakes the socket task.
  - `shutdown` now removes the pid file *before* stopping the writer, which frees the lock (Task 17 review).
- **`apps/emblem/src/main.rs`:** step 13 opens the socket. The startup `browser.update` calls go through `app::with_browser` (Task 17 review).
- **`emblem-store`:** `script_socket_path(profile_dir, world, tmp)` is the rule shared by the app and the CLI.
  - `<profile>/script.sock` when it fits in `sun_path` (103 bytes plus the NUL).
  - Otherwise `$TMPDIR/emblem-<world>.sock` (`emblem.sock` for the real world).
  - `None` when neither fits.
- **`emblem-sys-mac`:** `activate_pid` brings a process to the front only if it is an Emblem (`is_emblem`).
  - With a bundle identifier, it must be `app.emblem.Emblem`.
  - Without one, the executable's file name must be `emblem` (Task 17 review).
- **`apps/emblem-bench`:** `--world NAME <verb>` with the verbs `open`, `wait`, `text`, `shot`, `probe`, `close <id|all>`, `crash`, `pressure`, `raw` and `help`.
  - Arguments are parsed by hand.
  - Exit status: 0 ok, 1 `err` or a local failure, 2 unreachable, 64 a bad command line.
  - `HELP` still lists every SCRIPT command (gate `commands-complete`: ok, 30 commands).
- **Workspace:** `nix 0.31` (`socket`, `user`; MIT; no default features). `THIRD_PARTY_NOTICES.md` regenerated (+1 row). `cargo deny`: ok.

## Numbers

- `cargo test -p emblem`: 34 pass, 13 of them in `script`. `-p emblem-bench`: 6. `emblem-store`: `long_profile_path_falls_back_to_tmpdir`. `emblem-sys-mac`: `only_an_emblem_is_brought_to_the_front`. The `script` tests passed 5 runs in a row.
- **End to end** (`--world t1`, debug):
  - `open https://example.com` → `4`, `wait 4` → `null`, `text 4` → the page's text.
  - example.com no longer has an "Example Domain" heading in its body; the phrase is only in `<title>`, which `probe` shows. So I also served a local page with `python3 -m http.server`: `text 5` → `"Example Domain\n\nLocal page for the bench."`.
  - `crash 4` → `null`, then `probe` shows tab 4 `{"crashed":{"auto_reloaded":false}}`.
  - `pressure critical` → `{"slept":[3]}`. `raw tab.nope '{}'` exits 1. A world with no app exits 2.
- **Socket:** `srw-------` in `Emblem (t1)/`. A stale file left by a killed app was replaced at the next launch.
- **Idle CPU** with the socket open: CPU time 0:00.19 → 0:00.19 over 20 s.
- **Second launch** on `t1`: "already running for world t1; brought it to the front", exit 0 (unbundled, so the executable-name check is the one that ran).
- `scripts/ci-local.sh`: ok.

## Decided by agent

- `[decided-by-agent]` **Request fields.** `id`, `cmd` and `params` are all required, and the request must be a JSON object (serde would also read a struct from an array). Extra fields are ignored. Blank lines are skipped.
- `[decided-by-agent]` **Answer order.** Answers on a connection come in the order they are ready, so a client matches them by `id`. The CLI sends one request at a time.
- `[decided-by-agent]` **Accept errors** (EMFILE, say) log and wait 250 ms before the next `accept`. This is only on an error; an idle socket never wakes.
- `[decided-by-agent]` **CLI output.**
  - `open` prints the id only.
  - `shot` prints the output path as a JSON string.
  - `close all` prints the array of closed ids.
  - Each read waits for the command's own limit plus 30 s.
- `[decided-by-agent]` **`emblem-bench` reaches named worlds only.** `--world` takes a `World::parse` name; there is no flag for the real world, even with `script_socket` on.

## Still open

- **`page.screenshot` of a tab whose view is not in the window fails.** Bench tabs open in the background, and WebKit says `CGImageDestinationFinalize failed`, then `web-engine: screenshot failed`.
  - After `raw tab.select {"id":5}`, the shot also failed until the next frame had attached the view. A second try wrote a 2400×1448 PNG.
  - Task 19 should select the tab and wait a frame, or web-wk should snapshot detached views.
- **Clean quit was not driven here.** Cmd-Q needs the Accessibility permission this shell lacks, so the app was stopped with SIGTERM, which skips `on_app_quit`. The socket and the pid file stay behind. The next launch replaces the socket; the stale pid file is harmless (`activate_pid` checks that it is an Emblem).
- A parked request whose reply is evicted from the host's 256-reply map is never answered: it stays parked, and its client waits until its own read timeout. Every pending reply has an engine timer, and the map is drained on each landing, so this needs more than 256 replies between two wakes of the task.
