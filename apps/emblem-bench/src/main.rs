//! `emblem-bench`: a CLI on the script socket. Drives a running Emblem in a test world, for
//! benches, demos and agents (ADR-001 F13).
//!
//! `emblem-bench --world NAME <verb> [args]` finds the world's socket by the rule the app binds it
//! with (`emblem_store::script_socket_path` over `profile_dir`), sends one request per command
//! (`{"id", "cmd", "params"}`, one JSON line), and prints the `ok` value as JSON on stdout.
//!
//! Who is on the other end is checked before anything is sent (`getpeereid`): a socket served by
//! another user (one planted at the expected path) is refused, so it never gets a command or the
//! text of a page (R9).
//!
//! Exit status: 0 when the command answered `ok`; 1 when it answered `err` (printed on stderr as
//! `<code>: <message>`) or a local step failed (copying a screenshot); 2 when the socket cannot
//! be reached (no Emblem running on that world, it closed the connection, or the server is not
//! ours); 64 for a command line that is not one of the verbs.

#[cfg(unix)]
use std::io::{self, BufRead as _, BufReader, Write as _};
#[cfg(unix)]
use std::os::unix::net::UnixStream;
#[cfg(unix)]
use std::path::{Path, PathBuf};
#[cfg(unix)]
use std::process::ExitCode;
#[cfg(unix)]
use std::time::Duration;

#[cfg(unix)]
use emblem_primitives::World;
#[cfg(unix)]
use serde_json::{Value, json};

/// What `emblem-bench help` prints. It names every command a script may call (the commands on
/// the SCRIPT surface): `cargo xtask verify` (gate `commands-complete`) reads this constant and
/// fails when a SCRIPT command of the registry is not named in it.
#[cfg(unix)]
pub const HELP: &str = "\
usage: emblem-bench --world NAME <verb> [args]

Drives a running Emblem (`emblem --world NAME`) through its script socket. Prints the
answer as JSON on stdout. Exit status: 0 ok, 1 the command failed, 2 no Emblem to talk to,
64 a bad command line.

verbs:
  open <url>                    tab.new {url}; prints the new tab's id
  wait <id> [ms]                tab.wait {id, timeout_ms} (default 15000): until it has loaded
  text <id>                     page.text {id}: the page's text
  shot <id> <out.png>           page.screenshot {id, name}, then moves the picture to <out.png>
  probe                         window.probe: the tabs and the selected one
  close <id|all>                tab.close {id}; `all` closes every tab window.probe lists
  crash <id>                    tab.crashForTest {id} (test worlds)
  pressure <warning|critical>   tabs.pressureForTest {level} (test worlds)
  raw <cmd> <json>              any command below, with <json> as its params
  help                          this text

commands a script may call (raw <cmd> <json>):
tab.new
tab.newPrivate
tab.close
tab.reopen
tab.select
tab.selectIndex
tab.selectNext
tab.selectPrev
tab.move
tab.pin
tab.navigate
tab.reload
tab.stop
tab.rename
tab.back
tab.forward
tab.wait
tab.crashForTest
tab.gestureForTest
dialog.answerForTest
download.startForTest
bookmark.addForTest
history.clearForTest
settings.setForTest
reader.toggleForTest
curtain.hideForTest
pip.toggleForTest
update.checkForTest
update.installForTest
profile.new
profile.rename
profile.switch
profile.delete
tabs.pressureForTest
window.probe
window.resizeForTest
field.suggest
field.submit
page.text
page.screenshot
page.find
page.findEnd
space.new
space.rename
space.setIcon
space.setAccent
space.move
space.delete
space.enter
space.enterIndex
space.next
space.prev
tab.moveToSpace
split.open
split.join
split.focus
split.swap
split.rotate
split.separate
split.closeBoth
split.resize
agent.capabilities
agent.requestSession
agent.requestOrigin
agent.snapshot
agent.act
agent.fillForm
agent.waitFor
agent.handleDialog
agent.findRefs
agent.consoleMessages
agent.networkRequests
agent.networkRequest
agent.enableShim
agent.storage
agent.pageInfo
";

/// `wait`'s timeout when none is given, in milliseconds.
#[cfg(unix)]
const DEFAULT_WAIT_MS: u64 = 15_000;

/// How long the CLI waits for an answer beyond what the command itself may take: the engine
/// answers every pending request (a load, a page script, a screenshot within 10 s), so this only
/// fires when the app is stuck.
#[cfg(unix)]
const ANSWER_SLACK: Duration = Duration::from_secs(30);

/// The longest a page command waits in the engine (`page.text`, `page.screenshot`).
#[cfg(unix)]
const PAGE_TIMEOUT: Duration = Duration::from_secs(10);

/// What went wrong, and so the exit status.
#[cfg(unix)]
#[derive(Debug, PartialEq)]
enum Fail {
    /// 64: the command line.
    Usage(String),
    /// 1: the command answered `err`, or a local step failed.
    Command(String),
    /// 2: no Emblem to talk to.
    Unreachable(String),
}

#[cfg(unix)]
impl Fail {
    fn code(&self) -> u8 {
        match self {
            Fail::Command(_) => 1,
            Fail::Unreachable(_) => 2,
            Fail::Usage(_) => 64,
        }
    }
}

/// A verb and its arguments.
#[cfg(unix)]
#[derive(Debug, Clone, PartialEq)]
enum Verb {
    Help,
    Open(String),
    Wait { id: u64, ms: u64 },
    Text(u64),
    Shot { id: u64, out: PathBuf },
    Probe,
    Close(Option<u64>),
    Crash(u64),
    Pressure(String),
    Raw { cmd: String, params: Value },
}

/// The command line, read.
#[cfg(unix)]
#[derive(Debug, Clone, PartialEq)]
struct Cli {
    world: Option<World>,
    verb: Verb,
}

#[cfg(unix)]
fn usage(why: impl Into<String>) -> Fail {
    Fail::Usage(why.into())
}

#[cfg(unix)]
fn tab_id(s: &str) -> Result<u64, Fail> {
    s.parse::<u64>()
        .map_err(|_| usage(format!("`{s}` is not a tab id (a number)")))
}

/// Reads the arguments after the program name, by hand. `--world NAME` (or `--world=NAME`) may
/// come anywhere; the first other argument is the verb.
#[cfg(unix)]
fn parse(args: &[String]) -> Result<Cli, Fail> {
    let mut world = None;
    let mut rest: Vec<&str> = Vec::new();
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        let name = if arg == "--world" {
            Some(
                it.next()
                    .ok_or_else(|| usage("--world needs a name: --world NAME"))?
                    .as_str(),
            )
        } else {
            arg.strip_prefix("--world=")
        };
        match name {
            Some(name) => {
                if world.is_some() {
                    return Err(usage("--world is given more than once"));
                }
                world = Some(World::parse(name).map_err(|e| usage(format!("--world: {e}")))?);
            }
            None => rest.push(arg),
        }
    }
    let verb = match rest.as_slice() {
        [] => return Err(usage("no verb")),
        ["help" | "--help" | "-h", ..] => Verb::Help,
        ["open", url] => Verb::Open((*url).to_owned()),
        ["wait", id] => Verb::Wait {
            id: tab_id(id)?,
            ms: DEFAULT_WAIT_MS,
        },
        ["wait", id, ms] => Verb::Wait {
            id: tab_id(id)?,
            ms: ms
                .parse::<u64>()
                .map_err(|_| usage(format!("`{ms}` is not a number of milliseconds")))?,
        },
        ["text", id] => Verb::Text(tab_id(id)?),
        ["shot", id, out] => Verb::Shot {
            id: tab_id(id)?,
            out: PathBuf::from(out),
        },
        ["probe"] => Verb::Probe,
        ["close", "all"] => Verb::Close(None),
        ["close", id] => Verb::Close(Some(tab_id(id)?)),
        ["crash", id] => Verb::Crash(tab_id(id)?),
        ["pressure", level @ ("warning" | "critical")] => Verb::Pressure((*level).to_owned()),
        ["pressure", other] => {
            return Err(usage(format!(
                "pressure takes `warning` or `critical`, not `{other}`"
            )));
        }
        ["raw", cmd, params] => Verb::Raw {
            cmd: (*cmd).to_owned(),
            params: serde_json::from_str(params)
                .map_err(|e| usage(format!("raw: the params are not JSON: {e}")))?,
        },
        [verb, ..] => {
            return Err(usage(format!(
                "`{verb}`: not a verb, or not its arguments (see `emblem-bench help`)"
            )));
        }
    };
    if world.is_none() && verb != Verb::Help {
        return Err(usage("--world NAME is required"));
    }
    Ok(Cli { world, verb })
}

/// Where the world's profile and socket are.
#[cfg(unix)]
struct Paths {
    profile: PathBuf,
    socket: PathBuf,
}

/// The socket of `world` the way the app binds it (`emblem_store::client_socket_path`): in the
/// profile folder, or in the folder `$TMPDIR` names when the profile path is too long for a socket
/// (with no `$TMPDIR` it says what to set: this CLI does not link the window stack to ask the system).
#[cfg(unix)]
fn paths(world: &World) -> Result<Paths, Fail> {
    let home = std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .map(PathBuf::from)
        .ok_or_else(|| Fail::Unreachable("HOME is not set".to_owned()))?;
    paths_in(&home, std::env::var_os("TMPDIR").as_deref(), world)
}

/// `paths` for the given `HOME` and `TMPDIR`.
#[cfg(unix)]
fn paths_in(home: &Path, tmpdir: Option<&std::ffi::OsStr>, world: &World) -> Result<Paths, Fail> {
    let profile = emblem_store::profile_dir(home, world);
    let socket =
        emblem_store::client_socket_path(&profile, world, tmpdir).map_err(Fail::Unreachable)?;
    Ok(Paths { profile, socket })
}

/// The uid of the process on the other end of `stream` (`getpeereid`).
#[cfg(unix)]
fn peer_uid(stream: &UnixStream) -> io::Result<u32> {
    nix::unistd::getpeereid(stream)
        .map(|(uid, _gid)| uid.as_raw())
        .map_err(io::Error::from)
}

/// Our own uid.
#[cfg(unix)]
fn our_uid() -> u32 {
    nix::unistd::getuid().as_raw()
}

/// Is the server whose uid is `peer` the one we may talk to? Only us: another user's process on
/// the socket's path, or a peer whose uid cannot be read, is refused.
#[cfg(unix)]
fn check_server(peer: io::Result<u32>, ours: u32, socket: &Path) -> Result<(), Fail> {
    match peer {
        Ok(uid) if uid == ours => Ok(()),
        Ok(uid) => Err(Fail::Unreachable(format!(
            "the socket at {} is served by another user (uid {uid}, not {ours}): refusing to send anything",
            socket.display()
        ))),
        Err(e) => Err(Fail::Unreachable(format!(
            "cannot tell who serves the socket at {} ({e}): refusing to send anything",
            socket.display()
        ))),
    }
}

/// One connection to the socket.
#[cfg(unix)]
struct Conn {
    stream: UnixStream,
    reader: BufReader<UnixStream>,
    next_id: u64,
}

#[cfg(unix)]
impl Conn {
    /// Connects to `socket`, and only to a server that is us (`check_server`).
    fn open(socket: &Path) -> Result<Conn, Fail> {
        Conn::open_checked(socket, peer_uid, our_uid())
    }

    /// `open` with the peer's uid read by `peer` and our uid `ours` (the real ones in `open`). The
    /// check comes before anything is sent: a `Conn` of a foreign server does not exist.
    fn open_checked(
        socket: &Path,
        peer: fn(&UnixStream) -> io::Result<u32>,
        ours: u32,
    ) -> Result<Conn, Fail> {
        let stream = UnixStream::connect(socket).map_err(|e| {
            Fail::Unreachable(format!(
                "cannot reach Emblem at {}: {e}. Is it running with this --world?",
                socket.display()
            ))
        })?;
        check_server(peer(&stream), ours, socket)?;
        let reader = stream
            .try_clone()
            .map(BufReader::new)
            .map_err(|e| Fail::Unreachable(format!("{}: {e}", socket.display())))?;
        Ok(Conn {
            stream,
            reader,
            next_id: 1,
        })
    }

    /// Sends one request and waits up to `within` (plus `ANSWER_SLACK`) for its answer.
    fn call(&mut self, cmd: &str, params: Value, within: Duration) -> Result<Value, Fail> {
        let id = self.next_id;
        self.next_id += 1;
        let gone = |e: io::Error| Fail::Unreachable(format!("the connection to Emblem: {e}"));
        self.stream
            .set_read_timeout(Some(within + ANSWER_SLACK))
            .map_err(gone)?;
        let mut line = json!({ "id": id, "cmd": cmd, "params": params }).to_string();
        line.push('\n');
        self.stream.write_all(line.as_bytes()).map_err(gone)?;
        loop {
            let mut text = String::new();
            let n = self.reader.read_line(&mut text).map_err(|e| {
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) {
                    Fail::Unreachable(format!("{cmd}: no answer from Emblem"))
                } else {
                    gone(e)
                }
            })?;
            if n == 0 {
                return Err(Fail::Unreachable("Emblem closed the connection".to_owned()));
            }
            let answer: Value = serde_json::from_str(&text)
                .map_err(|e| Fail::Command(format!("not an answer: {e}: {text}")))?;
            // The answer of another request (none here, but the protocol allows it).
            if answer.get("id").and_then(Value::as_u64) != Some(id) {
                if let Some(err) = answer.get("err") {
                    return Err(Fail::Command(error_line(err)));
                }
                continue;
            }
            return answer_value(answer);
        }
    }
}

/// `<code>: <message>` of an `err` object.
#[cfg(unix)]
fn error_line(err: &Value) -> String {
    let code = err.get("code").and_then(Value::as_str).unwrap_or("?");
    let message = err.get("message").and_then(Value::as_str).unwrap_or("");
    format!("{code}: {message}")
}

/// The `ok` of an answer, or its `err` as a failure.
#[cfg(unix)]
fn answer_value(mut answer: Value) -> Result<Value, Fail> {
    if let Some(err) = answer.get("err") {
        return Err(Fail::Command(error_line(err)));
    }
    answer
        .get_mut("ok")
        .map(Value::take)
        .ok_or_else(|| Fail::Command(format!("an answer with neither ok nor err: {answer}")))
}

/// The screenshot's file name in the world's `screenshots` folder: ours, by pid and tab.
#[cfg(unix)]
fn shot_name(pid: u32, id: u64) -> String {
    format!("bench-{pid}-{id}.png")
}

/// Runs `verb` over `conn` and returns what to print.
#[cfg(unix)]
fn run(verb: &Verb, conn: &mut Conn, profile: &Path) -> Result<Value, Fail> {
    let quick = Duration::ZERO;
    match verb {
        Verb::Help => Ok(Value::Null),
        Verb::Open(url) => {
            let opened = conn.call("tab.new", json!({ "url": url }), quick)?;
            opened
                .get("id")
                .cloned()
                .ok_or_else(|| Fail::Command(format!("tab.new answered {opened}")))
        }
        Verb::Wait { id, ms } => conn.call(
            "tab.wait",
            json!({ "id": id, "timeout_ms": ms }),
            Duration::from_millis(*ms),
        ),
        Verb::Text(id) => conn.call("page.text", json!({ "id": id }), PAGE_TIMEOUT),
        Verb::Shot { id, out } => {
            let name = shot_name(std::process::id(), *id);
            conn.call(
                "page.screenshot",
                json!({ "id": id, "name": name }),
                PAGE_TIMEOUT,
            )?;
            let written = profile.join("screenshots").join(&name);
            std::fs::copy(&written, out).map_err(|e| {
                Fail::Command(format!(
                    "copy {} to {}: {e}",
                    written.display(),
                    out.display()
                ))
            })?;
            std::fs::remove_file(&written)
                .map_err(|e| Fail::Command(format!("{}: {e}", written.display())))?;
            Ok(Value::String(out.display().to_string()))
        }
        Verb::Probe => conn.call("window.probe", json!({}), quick),
        Verb::Close(Some(id)) => conn.call("tab.close", json!({ "id": id }), quick),
        Verb::Close(None) => {
            let probe = conn.call("window.probe", json!({}), quick)?;
            let ids: Vec<Value> = probe
                .get("tabs")
                .and_then(Value::as_array)
                .map(|tabs| tabs.iter().filter_map(|t| t.get("id").cloned()).collect())
                .unwrap_or_default();
            for id in &ids {
                conn.call("tab.close", json!({ "id": id }), quick)?;
            }
            Ok(Value::Array(ids))
        }
        Verb::Crash(id) => conn.call("tab.crashForTest", json!({ "id": id }), quick),
        Verb::Pressure(level) => {
            conn.call("tabs.pressureForTest", json!({ "level": level }), quick)
        }
        Verb::Raw { cmd, params } => conn.call(cmd, params.clone(), PAGE_TIMEOUT),
    }
}

#[cfg(unix)]
fn say(to: &mut dyn io::Write, text: &str) {
    // Nowhere to report a closed stdout or stderr.
    let _ignored = writeln!(to, "{text}");
}

#[cfg(unix)]
fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let done = parse(&args).and_then(|cli| {
        let Some(world) = cli.world.filter(|_| cli.verb != Verb::Help) else {
            return Ok(None);
        };
        let paths = paths(&world)?;
        let mut conn = Conn::open(&paths.socket)?;
        run(&cli.verb, &mut conn, &paths.profile).map(Some)
    });
    match done {
        Ok(None) => {
            say(&mut io::stdout(), HELP);
            ExitCode::SUCCESS
        }
        Ok(Some(v)) => {
            say(&mut io::stdout(), &v.to_string());
            ExitCode::SUCCESS
        }
        Err(fail) => {
            let text = match &fail {
                Fail::Usage(why) => format!("emblem-bench: {why}\n\n{HELP}"),
                Fail::Command(why) | Fail::Unreachable(why) => format!("emblem-bench: {why}"),
            };
            say(&mut io::stderr(), &text);
            ExitCode::from(fail.code())
        }
    }
}

#[cfg(windows)]
fn main() -> std::process::ExitCode {
    eprintln!("emblem-bench: the Windows script pipe comes with P7 W1b");
    std::process::ExitCode::from(2)
}

#[cfg(test)]
#[cfg(unix)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener;

    fn cli(line: &[&str]) -> Result<Cli, Fail> {
        parse(&line.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>())
    }

    fn verb(line: &[&str]) -> Verb {
        cli(line).unwrap().verb
    }

    #[test]
    fn the_verbs_parse() {
        let t1 = World::parse("t1").unwrap();
        assert_eq!(
            cli(&["--world", "t1", "open", "https://example.com"]).unwrap(),
            Cli {
                world: Some(t1.clone()),
                verb: Verb::Open("https://example.com".to_owned())
            }
        );
        // `--world` anywhere, in either spelling.
        assert_eq!(cli(&["probe", "--world=t1"]).unwrap().world, Some(t1));
        assert_eq!(
            verb(&["--world", "t1", "wait", "2"]),
            Verb::Wait { id: 2, ms: 15_000 }
        );
        assert_eq!(
            verb(&["--world", "t1", "wait", "2", "500"]),
            Verb::Wait { id: 2, ms: 500 }
        );
        assert_eq!(verb(&["--world", "t1", "text", "3"]), Verb::Text(3));
        assert_eq!(
            verb(&["--world", "t1", "shot", "3", "/tmp/a.png"]),
            Verb::Shot {
                id: 3,
                out: PathBuf::from("/tmp/a.png")
            }
        );
        assert_eq!(verb(&["--world", "t1", "close", "all"]), Verb::Close(None));
        assert_eq!(verb(&["--world", "t1", "close", "4"]), Verb::Close(Some(4)));
        assert_eq!(verb(&["--world", "t1", "crash", "4"]), Verb::Crash(4));
        assert_eq!(
            verb(&["--world", "t1", "pressure", "critical"]),
            Verb::Pressure("critical".to_owned())
        );
        assert_eq!(
            verb(&["--world", "t1", "raw", "tab.select", r#"{"id":2}"#]),
            Verb::Raw {
                cmd: "tab.select".to_owned(),
                params: json!({ "id": 2 })
            }
        );
        // Help needs no world.
        assert_eq!(verb(&["help"]), Verb::Help);
        assert_eq!(verb(&["--help"]), Verb::Help);
    }

    #[test]
    fn a_bad_line_is_a_usage_error() {
        for line in [
            &[][..],
            &["open", "https://example.com"],
            &["--world", "t1"],
            &["--world"],
            &["--world", "Bad Name", "probe"],
            &["--world", "a", "--world", "b", "probe"],
            &["--world", "t1", "open"],
            &["--world", "t1", "wait", "x"],
            &["--world", "t1", "wait", "1", "soon"],
            &["--world", "t1", "pressure", "normal"],
            &["--world", "t1", "raw", "tab.new", "{not json"],
            &["--world", "t1", "probe", "extra"],
            &["--world", "t1", "fly"],
        ] {
            let got = cli(line);
            assert!(matches!(got, Err(Fail::Usage(_))), "{line:?}: {got:?}");
            assert_eq!(got.unwrap_err().code(), 64);
        }
    }

    #[test]
    fn help_names_every_verb() {
        for verb in [
            "open", "wait", "text", "shot", "probe", "close", "crash", "pressure", "raw",
        ] {
            assert!(HELP.contains(&format!("\n  {verb} ")), "{verb}");
        }
    }

    /// A fake Emblem on a socket in a fresh folder: answers each request with `answer(cmd,
    /// params)` and records the requests.
    fn fake_emblem(
        answer: fn(&str, &Value) -> Value,
    ) -> (tempfile::TempDir, PathBuf, std::sync::mpsc::Receiver<Value>) {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("script.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        let (seen, requests) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let stream = stream.unwrap();
                let mut writer = stream.try_clone().unwrap();
                for line in BufReader::new(stream).lines() {
                    let req: Value = serde_json::from_str(&line.unwrap()).unwrap();
                    let body = answer(req["cmd"].as_str().unwrap(), &req["params"]);
                    let mut out = body;
                    out["id"] = req["id"].clone();
                    writeln!(writer, "{out}").unwrap();
                    seen.send(req).unwrap();
                }
            }
        });
        (dir, socket, requests)
    }

    fn browser(cmd: &str, params: &Value) -> Value {
        match cmd {
            "tab.new" => json!({ "ok": { "id": 7 } }),
            "window.probe" => {
                json!({ "ok": { "tabs": [{ "id": 1 }, { "id": 7 }], "selected": 1 } })
            }
            "page.text" => json!({ "ok": "Example Domain" }),
            "tab.close" if params["id"] == 99 => {
                json!({ "err": { "code": "not-found", "message": "no tab 99" } })
            }
            _ => json!({ "ok": null }),
        }
    }

    #[test]
    fn verbs_send_their_commands_and_print_the_answer() {
        let (dir, socket, seen) = fake_emblem(browser);
        let mut conn = Conn::open(&socket).unwrap();
        let open = Verb::Open("https://example.com".to_owned());
        assert_eq!(run(&open, &mut conn, dir.path()), Ok(json!(7)));
        let req = seen.recv().unwrap();
        assert_eq!(
            req,
            json!({ "id": 1, "cmd": "tab.new", "params": { "url": "https://example.com" } })
        );
        assert_eq!(
            run(&Verb::Text(7), &mut conn, dir.path()),
            Ok(json!("Example Domain"))
        );
        assert_eq!(seen.recv().unwrap()["params"], json!({ "id": 7 }));
        run(&Verb::Wait { id: 7, ms: 15_000 }, &mut conn, dir.path()).unwrap();
        assert_eq!(
            seen.recv().unwrap()["params"],
            json!({ "id": 7, "timeout_ms": 15_000 })
        );
        run(&Verb::Pressure("warning".to_owned()), &mut conn, dir.path()).unwrap();
        let req = seen.recv().unwrap();
        assert_eq!(req["cmd"], "tabs.pressureForTest");
        assert_eq!(req["params"], json!({ "level": "warning" }));
        run(&Verb::Crash(7), &mut conn, dir.path()).unwrap();
        assert_eq!(seen.recv().unwrap()["cmd"], "tab.crashForTest");
        // `close all`: the probe, then each tab it listed.
        assert_eq!(
            run(&Verb::Close(None), &mut conn, dir.path()),
            Ok(json!([1, 7]))
        );
        let cmds: Vec<Value> = (0..3).map(|_| seen.recv().unwrap()).collect();
        assert_eq!(cmds[0]["cmd"], "window.probe");
        assert_eq!(
            cmds[1],
            json!({ "id": 7, "cmd": "tab.close", "params": { "id": 1 } })
        );
        assert_eq!(cmds[2]["params"], json!({ "id": 7 }));
        // An `err` answer is a command failure, exit 1.
        let failed = run(&Verb::Close(Some(99)), &mut conn, dir.path()).unwrap_err();
        assert_eq!(failed, Fail::Command("not-found: no tab 99".to_owned()));
        assert_eq!(failed.code(), 1);
    }

    #[test]
    fn shot_moves_the_picture_out_of_the_profile() {
        let (dir, socket, seen) = fake_emblem(browser);
        let name = shot_name(std::process::id(), 7);
        assert_eq!(name, format!("bench-{}-7.png", std::process::id()));
        let shots = dir.path().join("screenshots");
        std::fs::create_dir_all(&shots).unwrap();
        // What the app would have written when it answered.
        std::fs::write(shots.join(&name), b"png").unwrap();
        let out = dir.path().join("out.png");
        let mut conn = Conn::open(&socket).unwrap();
        let shot = Verb::Shot {
            id: 7,
            out: out.clone(),
        };
        assert_eq!(
            run(&shot, &mut conn, dir.path()),
            Ok(Value::String(out.display().to_string()))
        );
        assert_eq!(
            seen.recv().unwrap()["params"],
            json!({ "id": 7, "name": name })
        );
        assert_eq!(std::fs::read(&out).unwrap(), b"png");
        assert!(!shots.join(&name).exists());
    }

    fn foreign_uid(_: &UnixStream) -> io::Result<u32> {
        Ok(our_uid().wrapping_add(1))
    }

    fn unknown_uid(_: &UnixStream) -> io::Result<u32> {
        Err(io::Error::other("no peer"))
    }

    /// F2: a server that is not us gets nothing. The check is the one `Conn::open` makes (it calls
    /// `open_checked` with the real `getpeereid`); here the answer of `getpeereid` is made up, and
    /// the fake server records every byte it is sent.
    #[test]
    fn client_refuses_foreign_server_uid() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("script.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        let (heard, bytes) = std::sync::mpsc::channel::<usize>();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut buf = [0_u8; 256];
                // The number of bytes the client sent before it closed (0 for none).
                let mut total = 0;
                while let Ok(n) = io::Read::read(&mut stream, &mut buf) {
                    if n == 0 {
                        break;
                    }
                    total += n;
                }
                heard.send(total).unwrap();
            }
        });
        let peers: [fn(&UnixStream) -> io::Result<u32>; 2] = [foreign_uid, unknown_uid];
        for peer in peers {
            let refused = Conn::open_checked(&socket, peer, our_uid()).err().unwrap();
            let Fail::Unreachable(why) = &refused else {
                panic!("{refused:?}");
            };
            assert!(why.contains("refusing to send"), "{why}");
            assert_eq!(refused.code(), 2);
            // It never sent a byte: the server sees the connection close with nothing.
            assert_eq!(bytes.recv_timeout(Duration::from_secs(5)).unwrap(), 0);
        }
        // The same server, checked for real, is us: accepted, and then it hears what is sent.
        let mut conn = Conn::open(&socket).unwrap();
        conn.stream.write_all(b"{}\n").unwrap();
        drop(conn);
        assert!(bytes.recv_timeout(Duration::from_secs(5)).unwrap() > 0);
    }

    /// The rare case: the profile path is too long for a socket (so the app put it in its per-user
    /// temporary folder) and this process has no `$TMPDIR`. The CLI says what to set and sends nothing
    /// (it never connects); with `$TMPDIR` it looks there.
    #[test]
    fn no_tmpdir_and_a_long_profile_path_says_what_to_set() {
        let t1 = World::parse("t1").unwrap();
        let long_home = PathBuf::from(format!("/Users/{}", "h".repeat(90)));
        let fail = paths_in(&long_home, None, &t1).err().unwrap();
        let Fail::Unreachable(why) = &fail else {
            panic!("{fail:?}");
        };
        assert!(
            why.contains("set TMPDIR to the folder Emblem uses"),
            "{why}"
        );
        assert_eq!(fail.code(), 2);
        let tmp = std::ffi::OsStr::new("/var/folders/ab/cd/T/");
        let found = paths_in(&long_home, Some(tmp), &t1).ok().unwrap();
        assert_eq!(
            found.socket,
            PathBuf::from("/var/folders/ab/cd/T/emblem-t1.sock")
        );
        // A usual home needs no `$TMPDIR`.
        let usual = paths_in(Path::new("/Users/me"), None, &t1).ok().unwrap();
        assert!(usual.socket.ends_with("Emblem (t1)/script.sock"));
    }

    #[test]
    fn no_emblem_is_unreachable() {
        let dir = tempfile::tempdir().unwrap();
        let fail = Conn::open(&dir.path().join("script.sock")).err().unwrap();
        assert!(matches!(fail, Fail::Unreachable(_)), "{fail:?}");
        assert_eq!(fail.code(), 2);
    }
}
