//! `cargo xtask bench`: the proof of Emblem's main claim, lightness (ADR-001 §6, "The first-slice
//! demo" and "How it's measured").
//!
//! - `cargo xtask bench demo-local`: the P2 memory demo as an automated test on local fixture
//!   pages (`demo_local`): eight checks, `target/bench/demo-local.json`, exit 1 if one fails.
//! - `cargo xtask bench demo [--idle-secs N]`: the same script on 50 real sites, for Emblem,
//!   Safari (`safaridriver`) and Search (its own bench socket, in a test world): a table and
//!   `target/bench/demo.json` (`demo`). Manual: the owner's Mac.
//! - `cargo xtask bench footprint [--runs N] [--label L] [--smoke]`: the own footprint over N
//!   launches as a distribution, and a resize/scroll smoke test of the window (`footprint`).
//!
//! What both share is here:
//! - the release build and the app bundle `target/bench/Emblem.app` (bundle id
//!   `app.emblem.Emblem`), launched through LaunchServices (`open -n -a`), so the app is its own
//!   *responsible* process and macOS attributes its WebKit processes to it;
//! - the test world `bench-<pid>` (R9): a fresh profile folder, never the real profile, removed
//!   at the end with the world's WebKit data store;
//! - the script-socket client (`Conn`), the protocol `emblem-bench` speaks: one JSON line
//!   `{"id","cmd","params"}` per request, one `{"id","ok"|"err"}` line per answer.

use std::io::{self, BufRead as _, BufReader, Write as _};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::time::{Duration, Instant};

use emblem_primitives::World;
use serde_json::{Value, json};

pub mod demo;
pub mod demo_local;
pub mod fixtures;
pub mod footprint;
pub mod measure;

/// The bundle id of the bench app (AGENTS.md: `app.emblem.Emblem`).
pub const BUNDLE_ID: &str = "app.emblem.Emblem";

/// The app's pid file in the profile folder (apps/emblem `wiring::PID_FILE`).
pub const PID_FILE: &str = "emblem.pid";

/// The extra Shield domains a test world reads (apps/emblem `wiring::TEST_SHIELD_EXTRA`).
pub const TEST_SHIELD_EXTRA: &str = "EMBLEM_TEST_SHIELD_EXTRA";

/// The namespace of the test-world WebKit store UUIDs (emblem-web-wk `config::WORLD_STORE_NAMESPACE`).
const WORLD_STORE_NAMESPACE: [u8; 16] = [
    0xa2, 0x2f, 0xfa, 0x72, 0x3c, 0xb6, 0x4a, 0xfa, 0x8c, 0xa9, 0x2d, 0xfc, 0x6f, 0xfa, 0x66, 0x25,
];

const USAGE: &str = "\
usage: cargo xtask bench <demo-local | demo | footprint> [options]

  demo-local [--no-build] [--keep-world]
      the P2 memory demo on local fixture pages, eight checks; writes target/bench/demo-local.json.
      Exit 0 when every check passes, 1 otherwise.
  demo [--no-build] [--idle-secs N] [--keep-world]
      the same script on the 50 sites of xtask/fixtures/sites-50.txt, on Emblem, Safari and
      Search; idles N seconds (default 900) before it measures; writes target/bench/demo.json.
      Exit 0 on the design's pass criteria, 1 when they fail, 2 when a browser needs a manual
      step first (it says which), or when a criterion could not be measured (the owner decides).
  footprint [--no-build] [--runs N] [--label NAME] [--smoke]
      the app's own footprint over N launches (default 10) of demo-local's 50-tab restore:
      min, median, p90, max; writes target/bench/footprint-NAME.json. --smoke also resizes the
      window and scrolls a page on the first run, with screenshots in target/bench/.

All need a logged-in GUI session. They use fresh test worlds `bench-<pid>[-N]` and remove them
at the end, and stop the app they launched. Ctrl-C skips that cleanup: the app keeps running and
the world folder stays (`~/Library/Application Support/Emblem (bench-…)`).";

/// `cargo xtask bench ...`.
pub fn run(root: &Path, args: &[String]) -> ExitCode {
    let (verb, rest) = match args.split_first() {
        Some((verb, rest)) => (verb.as_str(), rest),
        None => ("help", &[][..]),
    };
    let opts = match Options::parse(rest) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("bench: {e}\n\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    match verb {
        "demo-local" => demo_local::main(root, &opts),
        "demo" => demo::main(root, &opts),
        "footprint" => footprint::main(root, &opts),
        "help" | "--help" | "-h" => {
            println!("{USAGE}");
            ExitCode::SUCCESS
        }
        other => {
            eprintln!("bench: unknown command `{other}`\n\n{USAGE}");
            ExitCode::from(2)
        }
    }
}

/// The options of both commands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Options {
    /// Skip the release build (use the binaries already in `target/release`).
    pub no_build: bool,
    /// Leave the world folder in place (to look at it); the default removes it (R9).
    pub keep_world: bool,
    /// `demo`: how long the browsers idle before they are measured.
    pub idle_secs: u64,
    /// `footprint`: how many launches.
    pub runs: usize,
    /// `footprint`: the name of the setting measured (`d2`, `d3`), for the report's file name.
    pub label: String,
    /// `footprint`: the resize and scroll smoke test on the first run.
    pub smoke: bool,
}

impl Options {
    fn parse(args: &[String]) -> Result<Options, String> {
        let mut o = Options {
            no_build: false,
            keep_world: false,
            idle_secs: 900,
            runs: 10,
            label: "default".to_owned(),
            smoke: false,
        };
        let mut it = args.iter();
        while let Some(a) = it.next() {
            match a.as_str() {
                "--no-build" => o.no_build = true,
                "--keep-world" => o.keep_world = true,
                "--smoke" => o.smoke = true,
                "--runs" => {
                    let n = it.next().ok_or("--runs needs a number")?;
                    o.runs = n
                        .parse()
                        .ok()
                        .filter(|n| *n > 0)
                        .ok_or_else(|| format!("--runs: `{n}` is not a number of runs"))?;
                }
                "--label" => {
                    let l = it.next().ok_or("--label needs a name")?;
                    if l.is_empty() || !l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
                        return Err(format!("--label: `{l}` must be letters, digits and `-`"));
                    }
                    o.label.clone_from(l);
                }
                "--idle-secs" => {
                    let n = it.next().ok_or("--idle-secs needs a number")?;
                    o.idle_secs = n
                        .parse()
                        .map_err(|_| format!("--idle-secs: `{n}` is not a number of seconds"))?;
                }
                other => return Err(format!("unknown option `{other}`")),
            }
        }
        Ok(o)
    }
}

// ---- building and bundling ------------------------------------------------------------------

fn cargo() -> Command {
    Command::new(std::env::var("CARGO").unwrap_or_else(|_| "cargo".into()))
}

/// Runs `cmd` with its output on our terminal; an error unless it exits 0.
pub fn run_status(mut cmd: Command, what: &str) -> Result<(), String> {
    let status = cmd.status().map_err(|e| format!("{what}: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("{what} failed ({status})"))
    }
}

/// `cargo build --release -p emblem -p emblem-bench`.
pub fn build_release(root: &Path) -> Result<(), String> {
    let mut cmd = cargo();
    cmd.args([
        "build",
        "--release",
        "--locked",
        "-p",
        "emblem",
        "-p",
        "emblem-bench",
    ])
    .current_dir(root);
    run_status(cmd, "cargo build --release -p emblem -p emblem-bench")
}

/// `target/bench`, created.
pub fn bench_dir(root: &Path) -> Result<PathBuf, String> {
    let dir = root.join("target").join("bench");
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    Ok(dir)
}

/// The bundle's `Info.plist`. `NSAllowsArbitraryLoadsInWebContent`: a browser's pages load
/// `http://` sites, and without the key App Transport Security drops every cleartext load to a
/// named host from a bundled app's web views (IP addresses and `localhost` are exempt,
/// `ok.localhost` is not: the Shield control script never loaded). The key lifts ATS for web
/// content only; the app's own connections stay under it. (Search ships the broader
/// `NSAllowsArbitraryLoads`; Safari's bundle has neither key.)
pub fn info_plist() -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>CFBundleIdentifier</key>
	<string>{BUNDLE_ID}</string>
	<key>CFBundleExecutable</key>
	<string>emblem</string>
	<key>CFBundleName</key>
	<string>Emblem</string>
	<key>CFBundlePackageType</key>
	<string>APPL</string>
	<key>CFBundleShortVersionString</key>
	<string>{version}</string>
	<key>CFBundleVersion</key>
	<string>{version}</string>
	<key>LSMinimumSystemVersion</key>
	<string>14.0</string>
	<key>NSHighResolutionCapable</key>
	<true/>
	<key>NSAppTransportSecurity</key>
	<dict>
		<key>NSAllowsArbitraryLoadsInWebContent</key>
		<true/>
	</dict>
</dict>
</plist>
"#,
        version = env!("CARGO_PKG_VERSION"),
    )
}

/// `target/bench/Emblem.app`: `Contents/MacOS/emblem` (the release binary, copied) and
/// `Contents/Info.plist`. A bundle under `target/` is never the real world (apps/emblem
/// `world_args`), and the bench names its world anyway.
pub fn assemble_bundle(root: &Path) -> Result<PathBuf, String> {
    let binary = root.join("target").join("release").join("emblem");
    if !binary.is_file() {
        return Err(format!(
            "{} is missing: run without --no-build",
            binary.display()
        ));
    }
    let app = bench_dir(root)?.join("Emblem.app");
    let macos = app.join("Contents").join("MacOS");
    std::fs::create_dir_all(&macos).map_err(|e| format!("{}: {e}", macos.display()))?;
    let exe = macos.join("emblem");
    // Replace, not overwrite in place: a running copy keeps its own inode.
    let _old = std::fs::remove_file(&exe);
    std::fs::copy(&binary, &exe).map_err(|e| format!("copy to {}: {e}", exe.display()))?;
    let plist = app.join("Contents").join("Info.plist");
    std::fs::write(&plist, info_plist()).map_err(|e| format!("{}: {e}", plist.display()))?;
    Ok(app)
}

// ---- the world ------------------------------------------------------------------------------

/// The home folder.
pub fn home() -> Result<PathBuf, String> {
    std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .map(PathBuf::from)
        .ok_or_else(|| "HOME is not set".to_owned())
}

/// RFC 9562 §5.5 name-based UUID (v5, SHA-1) in its text form: what emblem-web-wk
/// `config::uuid_v5` + `uuid_text` give.
pub fn uuid_v5_text(namespace: &[u8; 16], name: &str) -> String {
    let mut hasher = sha1_smol::Sha1::new();
    hasher.update(namespace);
    hasher.update(name.as_bytes());
    let digest = hasher.digest().bytes();
    let mut b = [0_u8; 16];
    for (slot, byte) in b.iter_mut().zip(digest.iter()) {
        *slot = *byte;
    }
    b[6] = (b[6] & 0x0f) | 0x50;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h: String = b.iter().map(|x| format!("{x:02x}")).collect();
    let part = |r: std::ops::Range<usize>| h.get(r).unwrap_or("").to_owned();
    format!(
        "{}-{}-{}-{}-{}",
        part(0..8),
        part(8..12),
        part(12..16),
        part(16..20),
        part(20..32)
    )
}

/// The bench's test world and its folders.
#[derive(Debug, Clone)]
pub struct BenchWorld {
    pub name: String,
    /// `~/Library/Application Support/Emblem (bench-<pid>)`.
    pub profile: PathBuf,
    pub socket: PathBuf,
    /// The world's WebKit data store, `~/Library/WebKit/app.emblem.Emblem/WebsiteDataStore/<uuid>`.
    pub webkit_store: PathBuf,
}

impl BenchWorld {
    /// `bench-<pid>` under `home`. Refuses if its folder exists already: a fresh world only.
    pub fn fresh(home: &Path) -> Result<BenchWorld, String> {
        BenchWorld::fresh_named(home, &format!("bench-{}", std::process::id()))
    }

    /// The world `name` (which must start with `bench-`) under `home`, fresh: refused if its
    /// folder exists already.
    pub fn fresh_named(home: &Path, name: &str) -> Result<BenchWorld, String> {
        if !name.starts_with("bench-") {
            return Err(format!("{name}: a bench world's name starts with `bench-`"));
        }
        let name = name.to_owned();
        let world = World::parse(&name).map_err(|e| format!("world {name}: {e}"))?;
        if !world.is_test() {
            return Err(format!("{name} is not a test world"));
        }
        let profile = emblem_store::profile_dir(home, &world);
        if profile.exists() {
            return Err(format!(
                "{} exists already; the bench wants a fresh world",
                profile.display()
            ));
        }
        let socket = emblem_store::script_socket_path(&profile, &world, &std::env::temp_dir())
            .ok_or_else(|| format!("no socket path fits for {}", profile.display()))?;
        let webkit_store = home
            .join("Library")
            .join("WebKit")
            .join(BUNDLE_ID)
            .join("WebsiteDataStore")
            .join(uuid_v5_text(&WORLD_STORE_NAMESPACE, &name));
        Ok(BenchWorld {
            name,
            profile,
            socket,
            webkit_store,
        })
    }

    /// Removes the profile folder and the WebKit data store of this world (and nothing else).
    pub fn remove(&self) -> Vec<String> {
        let mut problems = Vec::new();
        for dir in [&self.profile, &self.webkit_store] {
            // R9 guard: the profile folder is removed only if its own name carries this world's
            // name (`Emblem (bench-…)`); the WebKit store is the folder `fresh` derived from that
            // name (its UUID), so it is this world's by construction.
            let ours = dir == &self.webkit_store
                || dir
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.contains(&self.name));
            if !ours {
                problems.push(format!("{}: not this world's folder; left", dir.display()));
                continue;
            }
            if dir.exists()
                && let Err(e) = std::fs::remove_dir_all(dir)
            {
                problems.push(format!("{}: {e}", dir.display()));
            }
        }
        problems
    }
}

/// A unique word for a marker URL: `<tag>-<pid><nanos>` in hex.
pub fn marker(tag: &str) -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default();
    format!("{tag}-{:x}{nanos:x}", std::process::id())
}

// ---- launching ------------------------------------------------------------------------------

/// Launches `app` through LaunchServices, a new instance (`open -n -a`), with `env` set
/// (`open --env`), its stderr to `stderr_log`, on `world`. Answers the moment just before `open`
/// ran (the cold start's zero).
pub fn launch_app(
    app: &Path,
    world: &BenchWorld,
    env: &[(&str, &str)],
    stderr_log: &Path,
) -> Result<Instant, String> {
    let mut cmd = Command::new("/usr/bin/open");
    cmd.arg("-n").arg("-a").arg(app);
    for (k, v) in env {
        cmd.arg("--env").arg(format!("{k}={v}"));
    }
    cmd.arg("--stderr").arg(stderr_log);
    cmd.arg("--stdout").arg(stderr_log);
    cmd.arg("--args").arg("--world").arg(&world.name);
    let started = Instant::now();
    run_status(cmd, "open -n -a Emblem.app")?;
    Ok(started)
}

/// The pid in the world's pid file now, if there is one: the cleanup's fallback when a launch
/// failed half-way (the app is up but the bench never learnt its pid).
pub fn pid_in_file(world: &BenchWorld) -> Option<i32> {
    std::fs::read_to_string(world.profile.join(PID_FILE))
        .ok()
        .and_then(|t| t.trim().parse::<i32>().ok())
        .filter(|p| *p > 0)
}

/// The pid in the world's pid file, once the app has written it (within `within`).
pub fn wait_pid(world: &BenchWorld, within: Duration) -> Result<i32, String> {
    let file = world.profile.join(PID_FILE);
    let deadline = Instant::now() + within;
    loop {
        if let Some(pid) = std::fs::read_to_string(&file)
            .ok()
            .and_then(|t| t.trim().parse::<i32>().ok())
            .filter(|p| *p > 0)
        {
            return Ok(pid);
        }
        if Instant::now() >= deadline {
            return Err(format!("no pid in {} after {within:?}", file.display()));
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Is `pid` still running?
pub fn alive(pid: i32) -> bool {
    emblem_sys_mac::proc::process_name(pid).is_some()
}

/// Sends `signal` (`TERM`, `KILL`) to `pid` with kill(1).
pub fn signal(pid: i32, signal: &str) -> Result<(), String> {
    let status = Command::new("/bin/kill")
        .arg(format!("-{signal}"))
        .arg(pid.to_string())
        .status()
        .map_err(|e| format!("kill -{signal} {pid}: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("kill -{signal} {pid}: {status}"))
    }
}

/// SIGTERM, then up to `within` for the process to go; SIGKILL after that. True if it went on
/// the TERM.
pub fn stop(pid: i32, within: Duration) -> bool {
    if !alive(pid) {
        return true;
    }
    let _sent = signal(pid, "TERM");
    let deadline = Instant::now() + within;
    while Instant::now() < deadline {
        if !alive(pid) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let _killed = signal(pid, "KILL");
    false
}

/// `stop`, only if `pid` is an Emblem (`proc_name` is `emblem`): a pid read back from a stale
/// pid file may belong to another process by now.
pub fn stop_emblem(pid: i32, within: Duration) -> bool {
    match emblem_sys_mac::proc::process_name(pid) {
        Some(name) if name == "emblem" => stop(pid, within),
        Some(_) => false,
        None => true,
    }
}

// ---- the script socket ----------------------------------------------------------------------

/// One connection to the app's script socket (the `emblem-bench` protocol).
pub struct Conn {
    stream: UnixStream,
    reader: BufReader<UnixStream>,
    next_id: u64,
}

/// How long a call waits beyond what its command may itself take.
const ANSWER_SLACK: Duration = Duration::from_secs(30);

impl Conn {
    pub fn open(socket: &Path) -> io::Result<Conn> {
        let stream = UnixStream::connect(socket)?;
        let reader = BufReader::new(stream.try_clone()?);
        Ok(Conn {
            stream,
            reader,
            next_id: 1,
        })
    }

    /// Sends `cmd` and waits up to `within` (plus 30 s) for its answer: the `ok` value, or the
    /// `err` as `<code>: <message>`.
    pub fn call(&mut self, cmd: &str, params: Value, within: Duration) -> Result<Value, String> {
        let id = self.next_id;
        self.next_id += 1;
        let gone = |e: io::Error| format!("{cmd}: the socket: {e}");
        self.stream
            .set_read_timeout(Some(within + ANSWER_SLACK))
            .map_err(gone)?;
        let mut line = json!({ "id": id, "cmd": cmd, "params": params }).to_string();
        line.push('\n');
        self.stream.write_all(line.as_bytes()).map_err(gone)?;
        loop {
            let mut text = String::new();
            if self.reader.read_line(&mut text).map_err(gone)? == 0 {
                return Err(format!("{cmd}: Emblem closed the connection"));
            }
            let mut answer: Value =
                serde_json::from_str(&text).map_err(|e| format!("{cmd}: {e}: {text}"))?;
            if answer.get("id").and_then(Value::as_u64) != Some(id) {
                continue;
            }
            if let Some(err) = answer.get("err") {
                let code = err.get("code").and_then(Value::as_str).unwrap_or("?");
                let message = err.get("message").and_then(Value::as_str).unwrap_or("");
                return Err(format!("{cmd}: {code}: {message}"));
            }
            return answer
                .get_mut("ok")
                .map(Value::take)
                .ok_or_else(|| format!("{cmd}: an answer without ok: {answer}"));
        }
    }

    pub fn probe(&mut self) -> Result<Value, String> {
        self.call("window.probe", json!({}), Duration::ZERO)
    }

    /// `tab.new {url}` (a bench tab, in the background): its id.
    pub fn open_tab(&mut self, url: &str) -> Result<u64, String> {
        let v = self.call("tab.new", json!({ "url": url }), Duration::ZERO)?;
        v.get("id")
            .and_then(Value::as_u64)
            .ok_or_else(|| format!("tab.new answered {v}"))
    }

    /// `tab.wait {id, timeout_ms}`.
    pub fn wait_tab(&mut self, id: u64, timeout: Duration) -> Result<Value, String> {
        let ms = u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX);
        self.call("tab.wait", json!({ "id": id, "timeout_ms": ms }), timeout)
    }

    pub fn select(&mut self, id: u64) -> Result<Value, String> {
        self.call("tab.select", json!({ "id": id }), Duration::ZERO)
    }
}

/// What the first moments of a launch took, from the `open` call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Launch {
    /// Until the app's pid file appeared: the process runs and holds the profile's lock.
    pub pid_file: Option<Duration>,
    /// Until the socket file appeared.
    pub socket_file: Option<Duration>,
    /// Until the first `window.probe` answer: the cold start.
    pub first_probe: Duration,
}

/// Connects and asks `window.probe` until it answers, from `started` on, for at most `within`,
/// noting on the way when the pid file and the socket file appeared: the timings, the
/// connection and the answer.
pub fn first_probe(
    world: &BenchWorld,
    started: Instant,
    within: Duration,
) -> Result<(Launch, Conn, Value), String> {
    let deadline = started + within;
    let pid_path = world.profile.join(PID_FILE);
    let mut pid_file = None;
    let mut socket_file = None;
    let mut last;
    loop {
        if pid_file.is_none() && pid_path.exists() {
            pid_file = Some(started.elapsed());
        }
        if socket_file.is_none() && world.socket.exists() {
            socket_file = Some(started.elapsed());
        }
        match Conn::open(&world.socket) {
            Ok(mut conn) => match conn.probe() {
                Ok(probe) => {
                    let first_probe = started.elapsed();
                    let launch = Launch {
                        pid_file: pid_file.or(pid_path.exists().then_some(first_probe)),
                        socket_file: socket_file.or(Some(first_probe)),
                        first_probe,
                    };
                    return Ok((launch, conn, probe));
                }
                Err(e) => last = e,
            },
            Err(e) => last = e.to_string(),
        }
        if Instant::now() >= deadline {
            return Err(format!(
                "no window.probe answer on {} within {within:?}: {last}",
                world.socket.display()
            ));
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// The tabs of a `window.probe` answer.
pub fn probe_tabs(probe: &Value) -> &[Value] {
    probe
        .get("tabs")
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice)
}

/// The `life` of tab `id` in a probe, as text (`"active"`, `"crashed"` for the object form).
pub fn life_of(probe: &Value, id: u64) -> Option<String> {
    let tab = probe_tabs(probe)
        .iter()
        .find(|t| t.get("id").and_then(Value::as_u64) == Some(id))?;
    match tab.get("life")? {
        Value::String(s) => Some(s.clone()),
        Value::Object(o) => o.keys().next().cloned(),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundle_info_plist_has_id() {
        let plist = info_plist();
        for (key, value) in [
            ("CFBundleIdentifier", "<string>app.emblem.Emblem</string>"),
            ("CFBundleExecutable", "<string>emblem</string>"),
            ("CFBundleName", "<string>Emblem</string>"),
            ("LSMinimumSystemVersion", "<string>14.0</string>"),
            ("NSHighResolutionCapable", "<true/>"),
            ("NSAllowsArbitraryLoadsInWebContent", "<true/>"),
        ] {
            let at = plist
                .find(&format!("<key>{key}</key>"))
                .unwrap_or_else(|| panic!("{key}"));
            let next = plist[at..].lines().nth(1).unwrap().trim();
            assert_eq!(next, value, "{key}");
        }
        // Web content only: the app-wide switch is not set.
        assert!(!plist.contains("<key>NSAllowsArbitraryLoads</key>"));
        assert!(plist.starts_with("<?xml"));
        assert!(plist.trim_end().ends_with("</plist>"));
    }

    #[test]
    fn uuid_matches_the_web_engine() {
        // emblem-web-wk config tests: the RFC vector and the store of world `t1`.
        let dns = [
            0x6b, 0xa7, 0xb8, 0x10, 0x9d, 0xad, 0x11, 0xd1, 0x80, 0xb4, 0x00, 0xc0, 0x4f, 0xd4,
            0x30, 0xc8,
        ];
        assert_eq!(
            uuid_v5_text(&dns, "python.org"),
            "886313e1-3b8a-5372-9b90-0c9aee199e5d"
        );
        assert_eq!(
            uuid_v5_text(&WORLD_STORE_NAMESPACE, "t1"),
            "fc9c7fff-1c92-5b02-85db-e14456338cc9"
        );
    }

    #[test]
    fn a_fresh_world_is_a_test_world_of_its_own() {
        let home = Path::new("/Users/someone");
        let w = BenchWorld::fresh(home).unwrap();
        assert_eq!(w.name, format!("bench-{}", std::process::id()));
        assert!(World::parse(&w.name).unwrap().is_test());
        assert!(
            w.profile
                .ends_with(format!("Emblem (bench-{})", std::process::id()))
        );
        assert!(
            w.webkit_store
                .starts_with("/Users/someone/Library/WebKit/app.emblem.Emblem/WebsiteDataStore")
        );
        assert!(w.socket.to_string_lossy().ends_with(".sock"));
    }

    #[test]
    fn options_parse() {
        let o = Options::parse(&[]).unwrap();
        assert_eq!((o.no_build, o.keep_world, o.idle_secs), (false, false, 900));
        let args: Vec<String> = ["--idle-secs", "60", "--no-build"]
            .iter()
            .map(|s| (*s).to_owned())
            .collect();
        let o = Options::parse(&args).unwrap();
        assert_eq!((o.no_build, o.idle_secs), (true, 60));
        assert!(Options::parse(&["--idle-secs".to_owned()]).is_err());
        assert!(Options::parse(&["--fast".to_owned()]).is_err());
        let args: Vec<String> = ["--runs", "12", "--label", "d2", "--smoke"]
            .iter()
            .map(|s| (*s).to_owned())
            .collect();
        let o = Options::parse(&args).unwrap();
        assert_eq!((o.runs, o.label.as_str(), o.smoke), (12, "d2", true));
        assert!(Options::parse(&["--runs".to_owned(), "0".to_owned()]).is_err());
        assert!(Options::parse(&["--label".to_owned(), "../x".to_owned()]).is_err());
    }

    #[test]
    fn probe_lives_read() {
        let probe = json!({ "tabs": [
            { "id": 1, "life": "active" },
            { "id": 2, "life": { "crashed": { "auto_reloaded": true } } }
        ], "selected": 1 });
        assert_eq!(life_of(&probe, 1).as_deref(), Some("active"));
        assert_eq!(life_of(&probe, 2).as_deref(), Some("crashed"));
        assert_eq!(life_of(&probe, 3), None);
        assert_eq!(probe_tabs(&json!({})).len(), 0);
    }
}
