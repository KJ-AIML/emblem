//! `cargo xtask bench demo`: the P2 memory demo on real sites (ADR-001 §6), on Emblem, Safari and
//! Search, for the owner's Mac.
//!
//! The script, the same for each browser:
//! - **Emblem**: a session of the 50 sites of `xtask/fixtures/sites-50.txt` is seeded into a fresh
//!   test world and the app is launched (only the selected tab loads); then 20 of the sites are
//!   browsed with the bench socket (`tab.new` + `tab.wait`).
//! - **Safari**: `safaridriver -p <port>` and the W3C WebDriver JSON API (a small blocking HTTP
//!   client here): a session, then the same 20 sites, each in a new tab. When Safari's remote
//!   automation is off, the command says how to turn it on and exits 2.
//! - **Search**: `/Applications/Search.app` launched with `SEARCH_PROBE=emblem-bench` (its test
//!   world `Search (emblem-bench)`, never the real profile), driven over that world's
//!   `bench.sock` (one JSON request per connection: `{"do":"open","url"}`, `{"do":"wait"}`,
//!   `{"do":"quit"}`). When the socket refuses, it prints the one manual step and exits 2.
//!
//! Then all three idle together for `--idle-secs` (900 by default) and are measured the same way
//! (`measure::sample`: own, total, CPU over 30 s). Blocked requests are not measurable from
//! outside any of the three (WebKit's content blockers report nothing to the app), so the column
//! says so. Exit 0 only when Emblem's own footprint is within budget, its idle CPU is under
//! 0.5 %, and its total is lower than Safari's and Search's.

use std::collections::BTreeSet;
use std::io::{Read as _, Write as _};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child as Process, Command, ExitCode, Stdio};
use std::time::{Duration, Instant};

use emblem_blueprint::Budgets;
use emblem_primitives::SiteUrl;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::measure::{self, Sample, System};
use super::{BenchWorld, Options};

/// The 50 sites.
pub const SITES: &str = include_str!("../../fixtures/sites-50.txt");
/// How many sites are browsed after the restore.
pub const BROWSE: usize = 20;
/// Search's test world for the bench.
pub const SEARCH_WORLD: &str = "emblem-bench";
/// Search's settings suite for that world (Search `Store.settings`).
pub const SEARCH_SUITE: &str = "com.officecommun.search.test.emblem-bench";
const SEARCH_APP: &str = "/Applications/Search.app";
/// How long a real page may take.
const LOAD: Duration = Duration::from_secs(30);

/// The sites of `text`: one URL per line, `#` comments and blank lines skipped.
pub fn sites(text: &str) -> Vec<String> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(str::to_owned)
        .collect()
}

/// One browser's row.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Row {
    pub browser: String,
    pub pid: Option<i32>,
    pub own_mb: Option<f64>,
    pub total_mb: Option<f64>,
    pub idle_cpu_percent: Option<f64>,
    /// `None`: not measurable from outside the browser.
    pub blocked_requests: Option<u64>,
    pub browsed: usize,
    pub failed_loads: Vec<String>,
    pub notes: Vec<String>,
    pub error: Option<String>,
}

impl Row {
    fn new(browser: &str) -> Row {
        Row {
            browser: browser.to_owned(),
            pid: None,
            own_mb: None,
            total_mb: None,
            idle_cpu_percent: None,
            blocked_requests: None,
            browsed: 0,
            failed_loads: Vec::new(),
            notes: Vec::new(),
            error: None,
        }
    }

    fn measured(&mut self, s: &Sample) {
        self.own_mb = Some(round1(measure::mb(s.own_bytes)));
        self.total_mb = Some(round1(measure::mb(s.total_bytes)));
        self.idle_cpu_percent = Some((s.cpu_percent * 1000.0).round() / 1000.0);
        self.notes.push(format!(
            "{} helper processes; app and helpers {:.3} % CPU",
            s.children.len(),
            s.total_cpu_percent
        ));
    }
}

fn round1(x: f64) -> f64 {
    (x * 10.0).round() / 10.0
}

/// `target/bench/demo.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DemoReport {
    pub command: String,
    pub idle_secs: u64,
    pub sites: usize,
    pub browsed: usize,
    pub emblem_cold_start_ms: Option<u64>,
    pub rows: Vec<Row>,
    pub pass: bool,
    pub why: Vec<String>,
}

/// The demo's answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// Every pass criterion of ADR-001 §6 measured and met.
    Pass,
    /// A measured criterion failed (exit 1).
    Fail(Vec<String>),
    /// Everything measured passed, but a criterion could not be measured, so the demo cannot say
    /// pass (exit 2): the owner decides.
    OwnerDecision(Vec<String>),
}

/// What `judge` says when the Shield criterion is unevaluated.
pub const BLOCKED_UNMEASURED: &str =
    "owner decision needed: blocked-request count not measured on real sites";

/// The design's pass criteria on the three rows: Emblem's own footprint within budget, its idle
/// CPU under 0.5 %, its total lower than Safari's and Search's, and the Shield blocking ads on
/// real sites (blocked requests > 0). The last one is not measurable from outside WebKit, so
/// while Emblem's `blocked_requests` is `None` the best answer is `OwnerDecision`, never `Pass`.
pub fn judge(rows: &[Row], budgets: &Budgets) -> Verdict {
    let mut why = Vec::new();
    let find = |name: &str| rows.iter().find(|r| r.browser == name);
    let Some(emblem) = find("Emblem") else {
        return Verdict::Fail(vec!["no Emblem row".to_owned()]);
    };
    match emblem.own_mb {
        Some(mb) if mb <= f64::from(budgets.own_process_mb) => {}
        Some(mb) => why.push(format!(
            "Emblem's own {mb} MB is over {} MB",
            budgets.own_process_mb
        )),
        None => why.push("Emblem's own footprint was not measured".to_owned()),
    }
    match emblem.idle_cpu_percent {
        Some(cpu) if measure::idle_ok(cpu, budgets) => {}
        Some(cpu) => why.push(format!("Emblem idles at {cpu} % CPU (must be under 0.5 %)")),
        None => why.push("Emblem's idle CPU was not measured".to_owned()),
    }
    for other in ["Safari", "Search"] {
        match (emblem.total_mb, find(other).and_then(|r| r.total_mb)) {
            (Some(e), Some(o)) if e < o => {}
            (Some(e), Some(o)) => why.push(format!(
                "Emblem's total {e} MB is not under {other}'s {o} MB"
            )),
            _ => why.push(format!("no total to compare with {other}")),
        }
    }
    match emblem.blocked_requests {
        Some(n) if n > 0 => {}
        Some(_) => why.push("the Shield blocked no request on the real sites".to_owned()),
        None if why.is_empty() => {
            return Verdict::OwnerDecision(vec![BLOCKED_UNMEASURED.to_owned()]);
        }
        None => why.push(BLOCKED_UNMEASURED.to_owned()),
    }
    if why.is_empty() {
        Verdict::Pass
    } else {
        Verdict::Fail(why)
    }
}

/// The table, one line per browser.
pub fn table(rows: &[Row]) -> String {
    let cell = |v: Option<f64>, digits: usize| {
        v.map_or_else(|| "—".to_owned(), |x| format!("{x:.digits$}"))
    };
    let mut out = format!(
        "{:<8} | {:>8} | {:>9} | {:>10} | {}\n",
        "browser", "own MB", "total MB", "idle CPU %", "blocked requests"
    );
    out.push_str(&format!(
        "{:-<8}-+-{:->8}-+-{:->9}-+-{:->10}-+-{:-<16}\n",
        "", "", "", "", ""
    ));
    for r in rows {
        out.push_str(&format!(
            "{:<8} | {:>8} | {:>9} | {:>10} | {}\n",
            r.browser,
            cell(r.own_mb, 1),
            cell(r.total_mb, 1),
            cell(r.idle_cpu_percent, 3),
            r.blocked_requests
                .map_or_else(|| "not measurable".to_owned(), |n| n.to_string())
        ));
    }
    out
}

/// Why the run stopped before measuring.
enum Stop {
    /// A browser needs a person first (exit 2): the step to take.
    Manual(String),
    Failed(String),
}

impl From<String> for Stop {
    fn from(e: String) -> Stop {
        Stop::Failed(e)
    }
}

/// `cargo xtask bench demo`.
pub fn main(root: &Path, opts: &Options) -> ExitCode {
    let list = sites(SITES);
    let mut report = DemoReport {
        command: "demo".to_owned(),
        idle_secs: opts.idle_secs,
        sites: list.len(),
        browsed: BROWSE,
        emblem_cold_start_ms: None,
        rows: Vec::new(),
        pass: false,
        why: Vec::new(),
    };
    let outcome = run(root, opts, &list, &mut report);
    let code = match outcome {
        Ok(()) => match judge(&report.rows, &Budgets::DEFAULT) {
            Verdict::Pass => {
                report.pass = true;
                ExitCode::SUCCESS
            }
            Verdict::Fail(why) => {
                report.why = why;
                ExitCode::FAILURE
            }
            Verdict::OwnerDecision(why) => {
                report.why = why;
                ExitCode::from(2)
            }
        },
        Err(Stop::Manual(step)) => {
            eprintln!("bench demo: {step}");
            report.why.push(step);
            ExitCode::from(2)
        }
        Err(Stop::Failed(e)) => {
            eprintln!("bench demo: {e}");
            report.why.push(e);
            ExitCode::FAILURE
        }
    };
    print!("{}", table(&report.rows));
    for w in &report.why {
        println!("  {w}");
    }
    println!("demo: {}", if report.pass { "PASS" } else { "FAIL" });
    if let Ok(dir) = super::bench_dir(root) {
        let path = dir.join("demo.json");
        let text = serde_json::to_string_pretty(&report).unwrap_or_default();
        match std::fs::write(&path, format!("{text}\n")) {
            Ok(()) => eprintln!("bench: wrote {}", path.display()),
            Err(e) => eprintln!("bench: {}: {e}", path.display()),
        }
    }
    code
}

/// What has to be stopped at the end, whatever happens.
#[derive(Default)]
struct Cleanup {
    emblem: Option<(BenchWorld, bool)>,
    emblem_pid: Option<i32>,
    safari: Option<Safari>,
    search_pid: Option<i32>,
}

impl Drop for Cleanup {
    fn drop(&mut self) {
        if let Some(safari) = self.safari.take() {
            safari.end();
        }
        if let Some(pid) = self.search_pid.take() {
            // `quit` as ⌘Q does, on its test world; TERM if it does not go.
            let _quit = search_ask(&json!({ "do": "quit" }), Duration::from_secs(5));
            let deadline = Instant::now() + Duration::from_secs(10);
            while super::alive(pid) && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(100));
            }
            super::stop(pid, Duration::from_secs(10));
        }
        // A launch that failed half-way: the world's pid file names the app.
        let pid = self.emblem_pid.take().or_else(|| {
            self.emblem
                .as_ref()
                .and_then(|(world, _)| super::pid_in_file(world))
        });
        if let Some(pid) = pid {
            super::stop_emblem(pid, Duration::from_secs(10));
        }
        if let Some((world, keep)) = self.emblem.take() {
            if keep {
                eprintln!(
                    "bench: --keep-world: {} left in place",
                    world.profile.display()
                );
            } else {
                for problem in world.remove() {
                    eprintln!("bench: cleanup: {problem}");
                }
            }
        }
    }
}

fn run(root: &Path, opts: &Options, list: &[String], report: &mut DemoReport) -> Result<(), Stop> {
    if list.len() < BROWSE + 1 {
        return Err(Stop::Failed(format!(
            "sites-50.txt has only {} sites",
            list.len()
        )));
    }
    let browse: Vec<&String> = list.iter().skip(1).take(BROWSE).collect();
    let mut cleanup = Cleanup::default();

    // Safari and Search first: if one needs a person, say so before the long part.
    eprintln!("bench demo: Safari (safaridriver)");
    let safari_was_running = !pids_named("Safari").is_empty();
    let safari = Safari::start();
    if safari.is_err() {
        // A refused session can still have launched Safari for automation: stop that one.
        stop_automation_safari();
    }
    cleanup.safari = Some(safari?);
    eprintln!("bench demo: Search (world {SEARCH_WORLD})");
    let search_pid = start_search()?;
    cleanup.search_pid = Some(search_pid);

    if !opts.no_build {
        super::build_release(root)?;
    }
    let app = super::assemble_bundle(root)?;
    let home = super::home()?;
    let world = BenchWorld::fresh(&home)?;
    cleanup.emblem = Some((world.clone(), opts.keep_world));
    let tabs: Vec<(SiteUrl, String)> = list
        .iter()
        .filter_map(|u| SiteUrl::parse(u).ok().map(|s| (s, u.clone())))
        .collect();
    {
        let store = emblem_store::Store::open(&world.profile).map_err(|e| e.to_string())?;
        store
            .seed_session_for_bench(&tabs, 0)
            .map_err(|e| e.to_string())?;
    }
    let log = super::bench_dir(root)?.join("demo-emblem.log");
    let started = super::launch_app(&app, &world, &[], &log)?;
    let (launch, mut conn, probe) = super::first_probe(&world, started, Duration::from_secs(60))?;
    let cold = launch.first_probe;
    report.emblem_cold_start_ms = u64::try_from(cold.as_millis()).ok();
    let emblem_pid = super::wait_pid(&world, Duration::from_secs(5))?;
    cleanup.emblem_pid = Some(emblem_pid);

    let mut emblem = Row::new("Emblem");
    emblem.pid = Some(emblem_pid);
    emblem.notes.push(format!(
        "{} tabs restored; cold start {} ms",
        super::probe_tabs(&probe).len(),
        cold.as_millis()
    ));
    if let Some(selected) = probe.get("selected").and_then(Value::as_u64)
        && let Err(e) = conn.wait_tab(selected, LOAD)
    {
        emblem.failed_loads.push(format!("restored tab: {e}"));
    }
    for url in &browse {
        let loaded = conn.open_tab(url).and_then(|id| conn.wait_tab(id, LOAD));
        match loaded {
            Ok(_) => emblem.browsed += 1,
            Err(e) => emblem.failed_loads.push(format!("{url}: {e}")),
        }
    }
    drop(conn);

    let mut safari = Row::new("Safari");
    if safari_was_running {
        safari
            .notes
            .push("Safari was already running: its own windows are in the numbers too".to_owned());
    }
    if let Some(driver) = cleanup.safari.as_mut() {
        for url in &browse {
            match driver.open_in_new_tab(url) {
                Ok(()) => safari.browsed += 1,
                Err(e) => safari.failed_loads.push(format!("{url}: {e}")),
            }
        }
    }
    let automation = automation_safari_pids();
    safari.pid = automation.first().copied();
    if safari.pid.is_none() {
        safari.pid = pids_named("Safari").into_iter().next();
        if safari.pid.is_some() {
            let note = "NO Safari with `--automation` found: measuring the first Safari process, \
                        which may be the person's own Safari and not the WebDriver one";
            eprintln!("bench demo: WARNING: {note}");
            safari.notes.push(format!("WARNING: {note}"));
        }
    } else if automation.len() > 1 {
        safari.notes.push(format!(
            "{} Safari processes with --automation; measured the first",
            automation.len()
        ));
    }

    let mut search = Row::new("Search");
    search.pid = Some(search_pid);
    search.notes.push(format!(
        "test world `Search ({SEARCH_WORLD})`; a test world with the bench on opens hidden"
    ));
    for url in &browse {
        match search_open_and_wait(url) {
            Ok(()) => search.browsed += 1,
            Err(e) => search.failed_loads.push(format!("{url}: {e}")),
        }
    }

    eprintln!("bench demo: idle for {} s", opts.idle_secs);
    std::thread::sleep(Duration::from_secs(opts.idle_secs));

    // The three are measured in the same 30 s, each its own process tree.
    let safari_pid = safari.pid;
    let rows = [
        (&mut emblem, Some(emblem_pid)),
        (&mut safari, safari_pid),
        (&mut search, Some(search_pid)),
    ];
    let mut samples = Vec::new();
    for (row, pid) in rows {
        match pid {
            Some(pid) => match measure::memory(&System, pid) {
                Ok(_) => samples.push((row, pid)),
                Err(e) => row.error = Some(e),
            },
            None => row.error = Some("no process to measure".to_owned()),
        }
    }
    let handles: Vec<_> = samples
        .iter()
        .map(|(_, pid)| {
            let pid = *pid;
            std::thread::spawn(move || {
                measure::sample(&System, pid, measure::CPU_WINDOW, &mut measure::sleep_wall)
            })
        })
        .collect();
    for ((row, _), handle) in samples.into_iter().zip(handles) {
        match handle.join() {
            Ok(Ok(s)) => row.measured(&s),
            Ok(Err(e)) => row.error = Some(e),
            Err(_) => row.error = Some("the sampling thread failed".to_owned()),
        }
    }
    report.rows = vec![emblem, safari, search];
    drop(cleanup);
    Ok(())
}

/// The pids of running processes called `name` (`pgrep -x`).
fn pids_named(name: &str) -> Vec<i32> {
    Command::new("/usr/bin/pgrep")
        .args(["-x", name])
        .output()
        .ok()
        .map(|o| {
            String::from_utf8_lossy(&o.stdout)
                .lines()
                .filter_map(|l| l.trim().parse().ok())
                .collect()
        })
        .unwrap_or_default()
}

// ---- a small blocking HTTP client (localhost only, for safaridriver) --------------------------

/// One HTTP/1.1 request to `127.0.0.1:<port>`, `Connection: close`: the status and the JSON body.
pub fn http_json(
    port: u16,
    method: &str,
    path: &str,
    body: Option<&Value>,
    timeout: Duration,
) -> Result<(u16, Value), String> {
    let mut s = TcpStream::connect((Ipv4Addr::LOCALHOST, port))
        .map_err(|e| format!("connect :{port}: {e}"))?;
    s.set_read_timeout(Some(timeout))
        .map_err(|e| e.to_string())?;
    let payload = body.map(Value::to_string).unwrap_or_default();
    let head = format!(
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json; charset=utf-8\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\n",
        payload.len()
    );
    s.write_all(head.as_bytes()).map_err(|e| e.to_string())?;
    s.write_all(payload.as_bytes()).map_err(|e| e.to_string())?;
    let mut raw = Vec::new();
    s.read_to_end(&mut raw)
        .map_err(|e| format!("{method} {path}: {e}"))?;
    parse_response(&raw)
}

/// An HTTP/1.1 response: the status and the body as JSON (`Content-Length` or chunked, or to the
/// end of the stream). An empty body is `null`.
pub fn parse_response(raw: &[u8]) -> Result<(u16, Value), String> {
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or("no end of the response head")?;
    let head = String::from_utf8_lossy(raw.get(..split).unwrap_or_default());
    let mut body = raw.get(split + 4..).unwrap_or_default().to_vec();
    let status = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|c| c.parse::<u16>().ok())
        .ok_or_else(|| format!("no status in `{head}`"))?;
    let chunked = head.lines().any(|l| {
        let l = l.to_ascii_lowercase();
        l.starts_with("transfer-encoding:") && l.contains("chunked")
    });
    if chunked {
        body = dechunk(&body)?;
    } else if let Some(len) = head.lines().find_map(|l| {
        let (k, v) = l.split_once(':')?;
        k.trim()
            .eq_ignore_ascii_case("content-length")
            .then(|| v.trim().parse::<usize>().ok())?
    }) {
        body.truncate(len);
    }
    if body.iter().all(u8::is_ascii_whitespace) {
        return Ok((status, Value::Null));
    }
    let value = serde_json::from_slice(&body)
        .map_err(|e| format!("not JSON ({e}): {}", String::from_utf8_lossy(&body)))?;
    Ok((status, value))
}

fn dechunk(mut rest: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    loop {
        let end = rest
            .windows(2)
            .position(|w| w == b"\r\n")
            .ok_or("a chunk without its size line")?;
        let size_text = String::from_utf8_lossy(rest.get(..end).unwrap_or_default()).to_string();
        let size = usize::from_str_radix(size_text.split(';').next().unwrap_or("").trim(), 16)
            .map_err(|_| format!("bad chunk size `{size_text}`"))?;
        rest = rest.get(end + 2..).unwrap_or_default();
        if size == 0 {
            return Ok(out);
        }
        out.extend_from_slice(rest.get(..size).ok_or("a short chunk")?);
        rest = rest.get(size + 2..).unwrap_or_default();
    }
}

// ---- Safari ---------------------------------------------------------------------------------

/// What Safari says when "Allow Remote Automation" is off.
fn automation_off(message: &str) -> bool {
    let m = message.to_ascii_lowercase();
    m.contains("remote automation") || m.contains("allow remote automation")
}

/// The step to take when it is.
pub const SAFARI_STEP: &str =
    "Enable Safari ▸ Develop ▸ Allow Remote Automation (once), then re-run";

/// `safaridriver` and one WebDriver session.
struct Safari {
    driver: Process,
    port: u16,
    session: String,
}

impl Safari {
    fn start() -> Result<Safari, Stop> {
        let port = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .and_then(|l| l.local_addr())
            .map(|a| a.port())
            .map_err(|e| format!("a free port: {e}"))?;
        let mut driver = Command::new("/usr/bin/safaridriver")
            .args(["-p", &port.to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("safaridriver: {e}"))?;
        let up = (0..100).any(|_| {
            std::thread::sleep(Duration::from_millis(100));
            http_json(port, "GET", "/status", None, Duration::from_secs(2)).is_ok()
        });
        if !up {
            let mut err = String::new();
            if let Some(mut e) = driver.stderr.take() {
                let _read = e.read_to_string(&mut err);
            }
            let _killed = driver.kill();
            let _reaped = driver.wait();
            if automation_off(&err) {
                return Err(Stop::Manual(SAFARI_STEP.to_owned()));
            }
            return Err(Stop::Failed(format!(
                "safaridriver did not answer on :{port}: {err}"
            )));
        }
        let caps = json!({ "capabilities": { "alwaysMatch": { "browserName": "safari" } } });
        let answer = http_json(
            port,
            "POST",
            "/session",
            Some(&caps),
            Duration::from_secs(60),
        );
        let session = match answer {
            Ok((200, v)) => v
                .pointer("/value/sessionId")
                .and_then(Value::as_str)
                .map(str::to_owned),
            Ok((_, v)) => {
                let message = v
                    .pointer("/value/message")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let _killed = driver.kill();
                let _reaped = driver.wait();
                if automation_off(&message) {
                    return Err(Stop::Manual(SAFARI_STEP.to_owned()));
                }
                return Err(Stop::Failed(format!("safaridriver refused a session: {v}")));
            }
            Err(e) => {
                let _killed = driver.kill();
                let _reaped = driver.wait();
                return Err(Stop::Failed(format!("safaridriver: {e}")));
            }
        };
        let Some(session) = session else {
            let _killed = driver.kill();
            let _reaped = driver.wait();
            return Err(Stop::Failed("safaridriver gave no session id".to_owned()));
        };
        let mut s = Safari {
            driver,
            port,
            session,
        };
        let _set = s.post("/timeouts", &json!({ "pageLoad": 30_000 }));
        Ok(s)
    }

    fn post(&mut self, path: &str, body: &Value) -> Result<Value, String> {
        let full = format!("/session/{}{path}", self.session);
        match http_json(
            self.port,
            "POST",
            &full,
            Some(body),
            LOAD + Duration::from_secs(10),
        )? {
            (200, v) => Ok(v),
            (code, v) => Err(format!("{path}: {code} {v}")),
        }
    }

    /// A new tab, made current, navigated to `url` (returns once the page has loaded, or the
    /// page-load timeout says it did not).
    fn open_in_new_tab(&mut self, url: &str) -> Result<(), String> {
        let made = self.post("/window/new", &json!({ "type": "tab" }))?;
        let handle = made
            .pointer("/value/handle")
            .and_then(Value::as_str)
            .ok_or_else(|| format!("window/new answered {made}"))?
            .to_owned();
        self.post("/window", &json!({ "handle": handle }))?;
        self.post("/url", &json!({ "url": url })).map(|_| ())
    }

    /// Ends the session (Safari closes its automation windows) and stops the driver, then any
    /// Safari still running for automation.
    fn end(mut self) {
        let path = format!("/session/{}", self.session);
        let _ended = http_json(self.port, "DELETE", &path, None, Duration::from_secs(20));
        let _killed = self.driver.kill();
        let _reaped = self.driver.wait();
        stop_automation_safari();
    }
}

/// The Safari processes safaridriver launched: their command line has `--automation`. A Safari
/// the person runs has no such argument.
fn automation_safari_pids() -> Vec<i32> {
    pids_named("Safari")
        .into_iter()
        .filter(|pid| {
            Command::new("/bin/ps")
                .args(["-o", "args=", "-p", &pid.to_string()])
                .output()
                .map(|o| {
                    String::from_utf8_lossy(&o.stdout)
                        .split_whitespace()
                        .any(|a| a == "--automation")
                })
                .unwrap_or(false)
        })
        .collect()
}

/// Stops each Safari that safaridriver launched (`automation_safari_pids`); the person's own
/// Safari is left alone.
fn stop_automation_safari() {
    std::thread::sleep(Duration::from_secs(1));
    for pid in automation_safari_pids() {
        super::stop(pid, Duration::from_secs(10));
    }
}

// ---- Search ---------------------------------------------------------------------------------

/// Search's bench socket in its `emblem-bench` test world.
fn search_socket() -> Result<PathBuf, String> {
    Ok(super::home()?
        .join("Library")
        .join("Application Support")
        .join(format!("Search ({SEARCH_WORLD})"))
        .join("bench.sock"))
}

/// The one manual step when Search does not open its socket.
pub fn search_step() -> String {
    format!(
        "Search's test world `{SEARCH_WORLD}` did not open its bench socket. Switch the bench on \
         for that test world once (it is the test world's own setting, not your Search's): \
         `defaults write {SEARCH_SUITE} bench -bool true`, then re-run"
    )
}

/// One request on a new connection; the answer is the first line, and `error` is a failure.
fn search_ask(request: &Value, within: Duration) -> Result<Value, String> {
    let socket = search_socket()?;
    let mut s = UnixStream::connect(&socket).map_err(|e| format!("{}: {e}", socket.display()))?;
    s.set_read_timeout(Some(within))
        .map_err(|e| e.to_string())?;
    s.write_all(format!("{request}\n").as_bytes())
        .map_err(|e| e.to_string())?;
    let mut raw = Vec::new();
    s.read_to_end(&mut raw).map_err(|e| e.to_string())?;
    let line = raw.split(|b| *b == b'\n').next().unwrap_or_default();
    let answer: Value =
        serde_json::from_slice(line).map_err(|e| format!("Search answered no JSON: {e}"))?;
    if let Some(err) = answer.get("error") {
        return Err(format!("Search: {err}"));
    }
    if answer
        .get("onScreen")
        .is_some_and(|v| !v.is_null() && v != &json!([]))
    {
        return Err(format!(
            "Search: a test window came onto a screen: {}",
            answer["onScreen"]
        ));
    }
    Ok(answer)
}

/// Launches Search on its test world and waits for its socket; the pid of the new process.
fn start_search() -> Result<i32, Stop> {
    if !Path::new(SEARCH_APP).is_dir() {
        return Err(Stop::Manual(format!("{SEARCH_APP} is not installed")));
    }
    let before: BTreeSet<i32> = pids_named("Search").into_iter().collect();
    let mut cmd = Command::new("/usr/bin/open");
    cmd.args(["-n", "-g", "-a", SEARCH_APP, "--env"])
        .arg(format!("SEARCH_PROBE={SEARCH_WORLD}"));
    super::run_status(cmd, "open -n -a Search")?;
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut pid = None;
    while Instant::now() < deadline {
        pid = pid.or_else(|| {
            pids_named("Search")
                .into_iter()
                .find(|p| !before.contains(p))
        });
        if pid.is_some() && search_ask(&json!({ "do": "tabs" }), Duration::from_secs(5)).is_ok() {
            break;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    let Some(pid) = pid else {
        return Err(Stop::Failed("Search did not start".to_owned()));
    };
    if search_ask(&json!({ "do": "tabs" }), Duration::from_secs(5)).is_err() {
        // Ours only: the process that was not there before the launch.
        super::stop(pid, Duration::from_secs(10));
        return Err(Stop::Manual(search_step()));
    }
    Ok(pid)
}

fn search_open_and_wait(url: &str) -> Result<(), String> {
    let opened = search_ask(
        &json!({ "do": "open", "url": url }),
        Duration::from_secs(25),
    )?;
    let id = opened
        .get("id")
        .and_then(Value::as_str)
        .ok_or_else(|| format!("open answered {opened}"))?;
    let waited = search_ask(
        &json!({ "do": "wait", "id": id, "seconds": LOAD.as_secs() }),
        LOAD + Duration::from_secs(10),
    )?;
    if waited.get("timeout").and_then(Value::as_bool) == Some(true) {
        return Err("still loading at the timeout".to_owned());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_list_has_fifty_public_sites() {
        let list = sites(SITES);
        assert_eq!(list.len(), 50);
        assert!(list.iter().all(|u| u.starts_with("https://")), "{list:?}");
        let unique: BTreeSet<&String> = list.iter().collect();
        assert_eq!(unique.len(), 50);
        assert!(list.iter().all(|u| SiteUrl::parse(u).is_ok()));
    }

    fn row(name: &str, own: f64, total: f64, cpu: f64) -> Row {
        Row {
            own_mb: Some(own),
            total_mb: Some(total),
            idle_cpu_percent: Some(cpu),
            ..Row::new(name)
        }
    }

    #[test]
    fn the_demo_passes_only_on_the_design_criteria() {
        let b = Budgets::DEFAULT;
        let good = [
            row("Emblem", 55.0, 900.0, 0.1),
            row("Safari", 300.0, 1500.0, 0.2),
            row("Search", 200.0, 1200.0, 0.3),
        ];
        // Everything measured passes, but the Shield criterion is not measured: the owner decides.
        assert_eq!(
            judge(&good, &b),
            Verdict::OwnerDecision(vec![BLOCKED_UNMEASURED.to_owned()])
        );
        let mut measured = good.clone();
        measured[0].blocked_requests = Some(12);
        assert_eq!(judge(&measured, &b), Verdict::Pass);
        let mut none_blocked = measured.clone();
        none_blocked[0].blocked_requests = Some(0);
        assert!(matches!(judge(&none_blocked, &b), Verdict::Fail(_)));
        let mut heavy = good.clone();
        heavy[0].own_mb = Some(84.0);
        assert!(matches!(judge(&heavy, &b), Verdict::Fail(_)));
        let mut busy = good.clone();
        busy[0].idle_cpu_percent = Some(0.5);
        assert!(matches!(judge(&busy, &b), Verdict::Fail(_)));
        let mut bigger = good.clone();
        bigger[0].total_mb = Some(1300.0);
        let Verdict::Fail(why) = judge(&bigger, &b) else {
            panic!("a bigger total must fail");
        };
        assert_eq!(why.len(), 2, "{why:?}");
        assert!(why[0].contains("not under Search"), "{why:?}");
        assert_eq!(why[1], BLOCKED_UNMEASURED);
        let mut missing = good.clone();
        missing[2].total_mb = None;
        assert!(matches!(judge(&missing, &b), Verdict::Fail(_)));
        let t = table(&good);
        assert!(t.contains("Emblem") && t.contains("not measurable"), "{t}");
    }

    #[test]
    fn responses_parse() {
        let plain = b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 24\r\n\r\n{\"value\":{\"ready\":true}}   ";
        let (status, v) = parse_response(plain).unwrap();
        assert_eq!(status, 200);
        assert_eq!(v, json!({ "value": { "ready": true } }));
        let chunked = b"HTTP/1.1 500 Internal\r\nTransfer-Encoding: chunked\r\n\r\n6\r\n{\"a\":1\r\n1\r\n}\r\n0\r\n\r\n";
        assert_eq!(parse_response(chunked).unwrap(), (500, json!({ "a": 1 })));
        assert_eq!(
            parse_response(b"HTTP/1.1 200 OK\r\n\r\n").unwrap(),
            (200, Value::Null)
        );
        assert!(parse_response(b"garbage").is_err());
        assert!(automation_off(
            "Could not create a session: You must enable the 'Allow Remote Automation' option in Safari's Develop menu to control Safari via WebDriver."
        ));
        assert!(!automation_off("session not created"));
    }
}
