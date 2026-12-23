//! The real `emblem-mcp` binary, over its stdio, against a fake Emblem on a real socket: what a
//! host would see. No Emblem is started, and nothing here touches a real profile or the network.

use std::error::Error;
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::path::Path;
#[cfg(unix)]
use std::path::PathBuf;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::thread::JoinHandle;

use emblem_primitives::World;
use serde_json::{Value, json};

#[cfg(windows)]
use emblem_sys_win::pipe::PipeListener as Listener;
#[cfg(unix)]
use std::os::unix::net::UnixListener as Listener;

type Res<T> = Result<T, Box<dyn Error>>;

const BIN: &str = env!("CARGO_BIN_EXE_emblem-mcp");

/// What names the folder the profiles are under.
const HOME: &str = if cfg!(windows) {
    "LOCALAPPDATA"
} else {
    "HOME"
};

/// `emblem-mcp` with `args`, a `HOME` of the test's own and, when given, a `TMPDIR`; nothing else
/// of the environment.
fn command(args: &[&str], home: &Path, tmp: Option<&Path>) -> Command {
    let mut c = Command::new(BIN);
    c.args(args)
        .env_clear()
        .env(HOME, home)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(tmp) = tmp {
        c.env("TMPDIR", tmp);
    }
    c
}

/// A fake Emblem on `socket`: answers `window.probe` with one tab and everything else with `null`,
/// and gives back the requests it saw when the connection ends.
fn fake_emblem(socket: &Path) -> Res<JoinHandle<Vec<Value>>> {
    let listener = Listener::bind(socket)?;
    Ok(std::thread::spawn(move || {
        let mut seen = Vec::new();
        let Ok((stream, _)) = listener.accept() else {
            return seen;
        };
        let Ok(mut writer) = stream.try_clone() else {
            return seen;
        };
        for line in BufReader::new(stream).lines() {
            let Ok(line) = line else { break };
            let Ok(request) = serde_json::from_str::<Value>(&line) else {
                break;
            };
            let ok = if request["cmd"] == "window.probe" {
                json!({ "tabs": [{ "id": 1, "title": "Fixture", "url": "http://127.0.0.1:1/", "life": "active" }], "selected": 1 })
            } else if request["cmd"] == "agent.requestSession" {
                // The person approves, in the mode asked.
                json!({ "session": 1, "mode": request["params"]["mode"] })
            } else {
                Value::Null
            };
            let _gone = writeln!(writer, "{}", json!({ "id": request["id"], "ok": ok }));
            seen.push(request);
        }
        seen
    }))
}

/// Writes `input`, closes stdin, and reads everything: the messages on stdout (each line must be a
/// JSON-RPC 2.0 message: nothing else is ever printed there), the exit status and stderr.
fn session(mut child: Child, input: &str) -> Res<(Vec<Value>, ExitStatus, String)> {
    let mut stdin = child.stdin.take().ok_or("no stdin")?;
    let mut stdout = child.stdout.take().ok_or("no stdout")?;
    let mut stderr = child.stderr.take().ok_or("no stderr")?;
    // A refused run may exit before it reads: the write then fails, which is fine.
    let _early_exit = stdin.write_all(input.as_bytes());
    drop(stdin);
    let mut out = String::new();
    stdout.read_to_string(&mut out)?;
    let mut err = String::new();
    stderr.read_to_string(&mut err)?;
    let status = child.wait()?;
    let mut messages = Vec::new();
    for line in out.lines() {
        let v: Value =
            serde_json::from_str(line).map_err(|e| format!("not JSON on stdout: {line:?}: {e}"))?;
        if v["jsonrpc"] != "2.0" {
            return Err(format!("not a JSON-RPC message: {line}").into());
        }
        messages.push(v);
    }
    Ok((messages, status, err))
}

/// The refusals: every one exits 64 with a sentence on stderr, prints nothing on stdout, makes no
/// file in `HOME`, and never connects to the socket it would otherwise use.
#[test]
fn the_real_binary_refuses_a_real_world_before_touching_anything() -> Res<()> {
    let home = tempfile::tempdir()?;
    let tmp = tempfile::tempdir()?;
    // A socket where the `dev` world's would be (the profile path is too long, so it is in
    // `$TMPDIR`): nothing may connect to it. (Not on Windows: that pipe is the whole machine's, and a
    // developer's Emblem may be serving it.)
    #[cfg(unix)]
    let listener = {
        let dev = World::parse("dev")?;
        let dev_socket = emblem_store::client_socket_path(
            &emblem_store::profile_dir(home.path(), &dev),
            &dev,
            Some(tmp.path().as_os_str()),
        )?;
        let listener = Listener::bind(&dev_socket)?;
        listener.set_nonblocking(true)?;
        listener
    };
    let cases: [&[&str]; 12] = [
        &[],
        &["--real"],
        &["--mode", "act"],
        &["--real-profile", "--world", "a"],
        &["--real-profile", "--mode", "root"],
        &["--world"],
        &["--world", ""],
        &["--world", "dev"],
        &["--world=dev"],
        &["--world", "../Emblem"],
        &["--world", "Emblem"],
        &["--world", "a", "--world", "b"],
    ];
    for args in cases {
        let child = command(args, home.path(), Some(tmp.path())).spawn()?;
        let (lines, status, err) = session(
            child,
            "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\"}\n",
        )?;
        assert!(lines.is_empty(), "{args:?}: something on stdout: {lines:?}");
        assert_eq!(status.code(), Some(64), "{args:?}: {err}");
        assert!(err.starts_with("emblem-mcp: "), "{args:?}: {err}");
    }
    assert_eq!(
        std::fs::read_dir(home.path())?.count(),
        0,
        "a file was made in HOME"
    );
    #[cfg(unix)]
    assert!(
        matches!(listener.accept(), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock),
        "a refused run connected to the socket"
    );
    Ok(())
}

/// `--help` prints its usage on stderr: stdout carries protocol lines only, in every run.
#[test]
fn help_prints_the_usage_on_stderr_and_stops() -> Res<()> {
    let home = tempfile::tempdir()?;
    let out = command(&["--help"], home.path(), None).output()?;
    assert!(out.status.success());
    assert!(out.stdout.is_empty(), "something on stdout");
    assert!(String::from_utf8(out.stderr)?.contains("usage: emblem-mcp --world NAME"));
    Ok(())
}

/// A non-UTF-8 argument is refused with exit 64 and one line, not a panic (exit 101).
#[test]
fn a_non_utf8_argument_exits_64_not_101() -> Res<()> {
    #[cfg(unix)]
    let bad: std::ffi::OsString = std::os::unix::ffi::OsStringExt::from_vec(b"t\xff".to_vec());
    // Half of a surrogate pair.
    #[cfg(windows)]
    let bad: std::ffi::OsString = std::os::windows::ffi::OsStringExt::from_wide(&[0x74, 0xd800]);
    let home = tempfile::tempdir()?;
    let mut c = Command::new(BIN);
    c.arg("--world")
        .arg(bad)
        .env_clear()
        .env(HOME, home.path())
        .stdin(Stdio::null());
    let out = c.output()?;
    assert_eq!(
        out.status.code(),
        Some(64),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(out.stdout.is_empty());
    let err = String::from_utf8(out.stderr)?;
    assert_eq!(err.lines().count(), 1, "{err}");
    assert!(err.contains("not UTF-8"), "{err}");
    Ok(())
}

/// A session: initialize, a notification, ping, tools/list and three calls (one that reaches the
/// socket, one refused for its address, one for a tool that does not exist), then the end of stdin.
#[test]
fn a_session_over_stdio_against_a_fake_socket() -> Res<()> {
    let home = tempfile::tempdir()?;
    let tmp = tempfile::tempdir()?;
    // A name of this run's own: a pipe's name is the whole machine's.
    let name = format!("t16stdio-{}", std::process::id());
    let world = World::parse(&name)?;
    let socket = if cfg!(windows) {
        emblem_store::script_pipe_name(&world).into()
    } else {
        emblem_store::client_socket_path(
            &emblem_store::profile_dir(home.path(), &world),
            &world,
            Some(tmp.path().as_os_str()),
        )?
    };
    let server = fake_emblem(&socket)?;
    let child = command(&["--world", &name], home.path(), Some(tmp.path())).spawn()?;
    let messages = [
        json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": { "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "t", "version": "0" } } }),
        json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
        json!({ "jsonrpc": "2.0", "id": 2, "method": "ping" }),
        json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/list" }),
        json!({ "jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": { "name": "list_tabs", "arguments": {} } }),
        json!({ "jsonrpc": "2.0", "id": 5, "method": "tools/call", "params": { "name": "open_tab", "arguments": { "url": "file:///etc/passwd" } } }),
        json!({ "jsonrpc": "2.0", "id": 6, "method": "tools/call", "params": { "name": "run", "arguments": { "cmd": "tab.new" } } }),
    ];
    let input = messages
        .iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    let (lines, status, err) = session(child, &input)?;
    assert!(status.success(), "{status:?} {err}");
    assert!(err.is_empty(), "stderr: {err}");
    // Six requests, six answers; the notification has none.
    assert_eq!(lines.len(), 6);
    assert_eq!(lines[0]["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(lines[1]["result"], json!({}));
    assert_eq!(
        lines[2]["result"]["tools"].as_array().map(Vec::len),
        Some(19)
    );
    let tabs = lines[3]["result"]["content"][0]["text"]
        .as_str()
        .ok_or("no text")?;
    assert!(tabs.starts_with("UNTRUSTED PAGE CONTENT"), "{tabs}");
    assert!(tabs.contains("Fixture"));
    assert_eq!(lines[4]["result"]["isError"], json!(true));
    assert_eq!(lines[5]["error"]["code"], -32602);
    // The fake saw one request: the probe. The refused address and the unknown tool never got there.
    let seen = server.join().map_err(|_| "the fake panicked")?;
    assert_eq!(seen.len(), 1, "{seen:?}");
    assert_eq!(seen[0]["cmd"], "window.probe");
    Ok(())
}

/// The rare case, with no `TMPDIR` (a host that passes only `HOME` and `PATH`) and a profile path
/// too long for a socket: the server does not guess (it does not link the window stack to ask the
/// system), exits 2 before it reads a message, says what to set, and sends nothing anywhere: a fake
/// Emblem in the system's per-user folder, where the app would have bound the socket, is never
/// connected to. With `TMPDIR` set to that folder, the same home works.
#[cfg(unix)]
#[test]
fn without_tmpdir_and_a_long_profile_path_it_says_what_to_set() -> Res<()> {
    // A home deep enough that the profile folder's own socket path cannot fit.
    let base = tempfile::tempdir()?;
    let home: PathBuf = base.path().join("h".repeat(90));
    std::fs::create_dir_all(&home)?;
    let world = World::parse("t16rare")?;
    assert!(
        emblem_store::profile_dir(&home, &world)
            .join("script.sock")
            .as_os_str()
            .len()
            > 103
    );
    // Where the app would have bound it: in a folder of our own, which `TMPDIR` can name.
    let tmp = tempfile::tempdir()?;
    let socket = emblem_store::client_socket_path(
        &emblem_store::profile_dir(&home, &world),
        &world,
        Some(tmp.path().as_os_str()),
    )?;
    let listener = Listener::bind(&socket)?;
    listener.set_nonblocking(true)?;
    let child = command(&["--world", "t16rare"], &home, None).spawn()?;
    let input = json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" }).to_string() + "\n";
    let (lines, status, err) = session(child, &input)?;
    assert!(lines.is_empty(), "something on stdout: {lines:?}");
    assert_eq!(status.code(), Some(2), "{err}");
    assert!(err.starts_with("emblem-mcp: "), "{err}");
    assert!(
        err.contains("set TMPDIR to the folder Emblem uses"),
        "{err}"
    );
    assert!(
        matches!(listener.accept(), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock),
        "the server connected somewhere without a TMPDIR"
    );
    // The same home with `TMPDIR` set to that folder: the server finds the fake.
    drop(listener);
    std::fs::remove_file(&socket)?;
    let server = fake_emblem(&socket)?;
    let child = command(&["--world", "t16rare"], &home, Some(tmp.path())).spawn()?;
    let input = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": "list_tabs" } })
        .to_string()
        + "\n";
    let (lines, status, err) = session(child, &input)?;
    assert!(status.success(), "{err}");
    let text = lines[0]["result"]["content"][0]["text"]
        .as_str()
        .ok_or("no text")?;
    assert!(text.contains("Fixture"), "{}", lines[0]);
    assert_eq!(server.join().map_err(|_| "the fake panicked")?.len(), 1);
    Ok(())
}

/// MCP 3g: the real profile only by `--real-profile`, in observe mode unless `--mode` says more.
/// The real binary over stdio against a fake Emblem where the real profile's socket would be: the
/// first tool asks for a session with the client's name and the mode (no `approval`: the real
/// profile always asks), `tools/list` is observe's, and nothing is sent before the ask. Not on
/// Windows: the real profile's pipe is the whole machine's, and the person's own Emblem may serve it.
#[cfg(unix)]
#[test]
fn the_real_profile_only_by_its_flag_and_through_a_session() -> Res<()> {
    let home = tempfile::tempdir()?;
    let tmp = tempfile::tempdir()?;
    let socket = emblem_store::client_socket_path(
        &emblem_store::profile_dir(home.path(), &World::Real),
        &World::Real,
        Some(tmp.path().as_os_str()),
    )?;
    if let Some(folder) = socket.parent() {
        std::fs::create_dir_all(folder)?;
    }
    let server = fake_emblem(&socket)?;
    let child = command(&["--real-profile"], home.path(), Some(tmp.path())).spawn()?;
    let messages = [
        json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": { "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "claude-code", "version": "2.1" } } }),
        json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }),
        json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": { "name": "act", "arguments": { "tab": 1, "ref_id": "e1", "action": "click" } } }),
        json!({ "jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": { "name": "list_tabs", "arguments": {} } }),
    ];
    let input = messages
        .iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    let (lines, status, err) = session(child, &input)?;
    assert!(status.success(), "{status:?} {err}");
    assert_eq!(lines.len(), 4);
    let tools: Vec<&str> = lines[1]["result"]["tools"]
        .as_array()
        .ok_or("no tools")?
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    assert!(tools.contains(&"read_page") && tools.contains(&"request_session"));
    for mutating in ["act", "open_tab", "navigate", "fill_form", "request_origin"] {
        assert!(!tools.contains(&mutating), "observe lists {mutating}");
    }
    // `act` is no tool of an observe session: refused here, nothing sent.
    assert_eq!(lines[2]["error"]["code"], -32602);
    assert_eq!(lines[3]["result"]["isError"], json!(false), "{}", lines[3]);
    let seen = server.join().map_err(|_| "the fake panicked")?;
    assert_eq!(seen.len(), 2, "{seen:?}");
    assert_eq!(seen[0]["cmd"], "agent.requestSession");
    assert_eq!(
        seen[0]["params"],
        json!({ "client": "claude-code", "version": "2.1", "mode": "observe" })
    );
    assert_eq!(seen[1]["cmd"], "window.probe");
    Ok(())
}
