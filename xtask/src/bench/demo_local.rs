//! `cargo xtask bench demo-local`: the P2 memory demo (ADR-001 §6) as an automated test, on
//! local fixture pages, in a fresh test world (`bench-<pid>`, R9).
//!
//! In order:
//! 0. the release build, then the WindowServer suites (`PRECHECKS`):
//!    `cargo test -p emblem-web-wk --test wk -- --ignored` (R5: the web engine's) and
//!    `cargo test -p emblem-sys-mac --test window -- --ignored` (the window hosting's, I1's
//!    prune included). Both pass first, or the demo fails;
//! 1. a session of 50 fixture tabs is seeded into the world's store (selected: the first), the
//!    fixture server starts, and `target/bench/Emblem.app` is launched with `open -n -a`;
//! 2. the checks, numbered as in the brief:
//!    1. **restore**: `window.probe` shows 50 tabs and at most 2 WebContent processes are ours
//!       (the selected tab's, and the spare WebKit may keep);
//!    2. **cold start**: from the `open` call to the first `window.probe` answer, within
//!       `cold_start_ms`;
//!    7. **own footprint** with the 50 restored tabs, within `own_process_mb`;
//!    8. **idle CPU** over 30 s, under 0.5 %;
//!    3. **pressure**: three bench tabs in the background, `pressure critical`, and all three are
//!       `sleeping` (no background view is left) while `probe` still answers, and no page pings
//!       for 2.5 s starting 300 ms after the call answered (`split_pings`: a ping already sent when
//!       the view went can reach the server a few ms after the answer, and is counted apart).
//!       Then the same with the window hidden (`hidden_pressure_check`): a fourth bench tab that
//!       was selected and left, the app hidden, `pressure critical`, and its page silent while
//!       the app is still hidden;
//!    4. **shield**: the ad-host page loads, its first-party and control scripts reach the
//!       server, and `ads.localhost/ad.js` (the test Shield list) never does;
//!    6. **crash**: a selected tab whose page process is killed reloads once and is active
//!       again; a second kill leaves it `crashed`, and the server saw exactly one reload;
//!    5. **private**: a private tab's marker URL is loaded, the app is quit (SIGTERM, after the
//!       writer's 1 s debounce), and the marker is in no file of the world folder or its WebKit
//!       store, while a restored tab's marker is (so the scan reads what is there);
//! 3. `target/bench/demo-local.json`, the world folder removed, exit 1 if a check failed.
//!
//! A budget is never relaxed to pass: the numbers come from `Budgets::DEFAULT`.

use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::time::{Duration, Instant};

use emblem_blueprint::Budgets;
use emblem_primitives::SiteUrl;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::fixtures::{self, Server};
use super::measure::{self, System, WEB_CONTENT};
use super::{BENCH_BUNDLE_ID, BenchWorld, Conn, Options, TEST_SHIELD_EXTRA};

/// The tabs in the seeded session.
pub const RESTORED_TABS: usize = 50;
/// The most WebContent processes right after restore: the selected tab's and WebKit's spare.
pub const MAX_WEB_CONTENT_AT_RESTORE: usize = 2;
/// The window the app opens (apps/emblem `ui::window::open`), the size every footprint here is
/// measured at.
pub const WINDOW: &str = "1200x800 pt";
/// How long the app is left after the selected tab loaded before memory and CPU are read.
const SETTLE: Duration = Duration::from_secs(10);
/// How long a page may take to load.
const LOAD: Duration = Duration::from_secs(20);

/// One check's result.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Check {
    pub id: u8,
    pub name: String,
    pub pass: bool,
    pub detail: String,
}

/// The budgets the run was held to (`Budgets::DEFAULT`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BudgetsUsed {
    pub own_process_mb: u32,
    pub idle_cpu_below_percent: f64,
    pub cold_start_ms: u32,
}

/// Every number the run read. `None` where the step did not get that far.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Numbers {
    pub app_pid: Option<i32>,
    /// `responsible_pid(app)`: the app itself when LaunchServices started it.
    pub app_responsible_pid: Option<i32>,
    pub cold_start_ms: Option<u64>,
    /// From `open` to the app's pid file: LaunchServices, the process start and `Store::open`.
    pub pid_file_ms: Option<u64>,
    /// From `open` to the script socket's file (bound just before the window opens).
    pub socket_file_ms: Option<u64>,
    pub restored_tabs: Option<usize>,
    pub web_content_after_restore: Option<usize>,
    pub own_mb: Option<f64>,
    pub total_mb: Option<f64>,
    pub idle_cpu_percent: Option<f64>,
    /// The app and its children together, over the same 30 s.
    pub idle_cpu_total_percent: Option<f64>,
    /// What the app was responsible for when memory was read.
    pub children: Vec<measure::Child>,
    pub slept: Vec<u64>,
    pub ad_script_requests: usize,
    pub control_script_requests: usize,
    pub crash_page_requests: Option<usize>,
    pub scanned_files: usize,
    pub scanned_bytes: u64,
    pub private_marker_files: Vec<String>,
    pub restored_marker_files: Vec<String>,
    /// Check 5's positive control: restored tab 0 navigated to a page with this run's control
    /// marker before the private tab opened. It must be on disk after the quit.
    pub control_marker_files: Vec<String>,
    /// Every folder check 5 scanned, and whether it existed.
    pub scan_roots: Vec<ScanRoot>,
    /// Check 3: per bench tab, the `/alive` pings its page sent before `pressure critical`, and
    /// in the 2.5 s after it.
    pub alive_pings_before: Vec<usize>,
    /// Check 3: the pings in the 2.5 s window that starts `pressure_settle_ms` after the call
    /// answered (judged: all must be 0).
    pub alive_pings_after: Vec<usize>,
    /// Check 3: the pings that reached the server between the call's answer and the start of that
    /// window (counted, not judged: a request the page had already sent when its view went).
    pub alive_pings_settling: Vec<usize>,
    /// Check 3: how long after the call answered the window started, in ms.
    pub pressure_settle_ms: Option<u64>,
    /// Check 3: per bench tab, when each `/alive` ping reached the server, in ms from the moment
    /// `tabs.pressureForTest critical` answered (negative: before it), from 1.5 s before to the
    /// end of the 2.5 s window. Where a late ping lands.
    pub alive_offsets_ms: Vec<Vec<i64>>,
    /// Check 3: how long `tabs.pressureForTest critical` took to answer, and how long after that
    /// answer the `window.probe` that showed the tabs `sleeping` was answered, in ms.
    pub pressure_call_ms: Option<u64>,
    pub probe_after_pressure_ms: Option<u64>,
    /// Check 3 with the window hidden: the `/alive` pings of the bench tab that had been selected,
    /// before `pressure critical`, and in the window after it (judged: must be 0); whether the app
    /// was still hidden when the window ended.
    pub hidden_pings_before: Option<usize>,
    pub hidden_pings_after: Option<usize>,
    pub hidden_throughout: Option<bool>,
    /// `footprint -p <app>` when memory was read: its category lines (`IOSurface`, `MALLOC_*`,
    /// ...), largest first, as it prints them. The whole output is in
    /// `target/bench/demo-local-footprint.txt`.
    pub footprint_top: Vec<String>,
}

/// One folder of check 5's scan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScanRoot {
    pub path: String,
    pub existed: bool,
}

/// `target/bench/demo-local.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Report {
    pub command: String,
    pub world: String,
    pub window: String,
    pub budgets: BudgetsUsed,
    /// Before the demo: the web engine's WindowServer tests (R5).
    pub prechecks: Vec<Check>,
    pub numbers: Numbers,
    /// The brief's eight, by id.
    pub checks: Vec<Check>,
    pub pass: bool,
    /// What stopped the run early, if anything.
    pub error: Option<String>,
    pub notes: Vec<String>,
}

/// The eight checks' names, by id.
pub const CHECKS: [(u8, &str); 8] = [
    (1, "restore: 50 tabs, at most 2 WebContent processes"),
    (
        2,
        "cold start: open to first window.probe answer within cold_start_ms",
    ),
    (
        3,
        "pressure critical: background views destroyed, probe answers",
    ),
    (4, "shield: the fixture ad request is never sent"),
    (
        5,
        "private: the private tab's URL is in no file of the world after quit",
    ),
    (6, "crash: one automatic reload, then Crashed (no loop)"),
    (
        7,
        "own footprint with 50 restored tabs within own_process_mb",
    ),
    (8, "idle CPU over 30 s under 0.5 %"),
];

impl Report {
    pub fn new(world: &str) -> Report {
        let b = Budgets::DEFAULT;
        Report {
            command: "demo-local".to_owned(),
            world: world.to_owned(),
            window: WINDOW.to_owned(),
            budgets: BudgetsUsed {
                own_process_mb: b.own_process_mb,
                idle_cpu_below_percent: f64::from(b.idle_cpu_percent) + measure::IDLE_CPU_BELOW,
                cold_start_ms: b.cold_start_ms,
            },
            prechecks: Vec::new(),
            numbers: Numbers::default(),
            checks: Vec::new(),
            pass: false,
            error: None,
            notes: Vec::new(),
        }
    }

    /// Records check `id`.
    pub fn check(&mut self, id: u8, pass: bool, detail: impl Into<String>) {
        let name = CHECKS
            .iter()
            .find(|(i, _)| *i == id)
            .map_or("?", |(_, n)| *n);
        self.checks.retain(|c| c.id != id);
        self.checks.push(Check {
            id,
            name: name.to_owned(),
            pass,
            detail: detail.into(),
        });
    }

    /// Fills in every check that did not run as failed, sorts them, and sets `pass`: true only
    /// when every precheck and all eight checks passed and nothing stopped the run.
    pub fn finish(&mut self) {
        for (id, _) in CHECKS {
            if !self.checks.iter().any(|c| c.id == id) {
                let why = self
                    .error
                    .clone()
                    .unwrap_or_else(|| "did not run".to_owned());
                self.check(id, false, format!("not run: {why}"));
            }
        }
        self.checks.sort_by_key(|c| c.id);
        self.pass = self.error.is_none()
            && self.prechecks.iter().all(|c| c.pass)
            && self.checks.len() == CHECKS.len()
            && self.checks.iter().all(|c| c.pass);
    }
}

// ---- the scan -------------------------------------------------------------------------------

/// What a scan of folders found.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Scan {
    pub files: usize,
    pub bytes: u64,
    /// For each needle, the files that hold it.
    pub hits: Vec<Vec<PathBuf>>,
}

/// `needle` as UTF-16LE bytes (how some stores keep text).
fn utf16le(needle: &str) -> Vec<u8> {
    needle.encode_utf16().flat_map(u16::to_le_bytes).collect()
}

/// Does `hay` hold `needle`?
pub fn contains(hay: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty() && hay.windows(needle.len()).any(|w| w == needle)
}

/// Reads every byte of every regular file under `roots` (symbolic links are not followed; a
/// root that does not exist is skipped) and says which files hold each needle, as UTF-8 or as
/// UTF-16LE.
pub fn scan(roots: &[PathBuf], needles: &[&str]) -> Scan {
    let forms: Vec<[Vec<u8>; 2]> = needles
        .iter()
        .map(|n| [n.as_bytes().to_vec(), utf16le(n)])
        .collect();
    let mut out = Scan {
        hits: vec![Vec::new(); needles.len()],
        ..Scan::default()
    };
    let mut stack: Vec<PathBuf> = roots.to_vec();
    while let Some(path) = stack.pop() {
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.is_dir() {
            if let Ok(entries) = std::fs::read_dir(&path) {
                stack.extend(entries.filter_map(|e| e.ok().map(|e| e.path())));
            }
            continue;
        }
        if !meta.is_file() {
            continue;
        }
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        out.files += 1;
        out.bytes = out
            .bytes
            .saturating_add(u64::try_from(bytes.len()).unwrap_or(u64::MAX));
        for (i, [utf8, utf16]) in forms.iter().enumerate() {
            if (contains(&bytes, utf8) || contains(&bytes, utf16))
                && let Some(list) = out.hits.get_mut(i)
            {
                list.push(path.clone());
            }
        }
    }
    for list in &mut out.hits {
        list.sort();
    }
    out
}

// ---- the run --------------------------------------------------------------------------------

/// The app and the things the run must clean up, whatever happens (`daily` uses it too).
pub(super) struct Live {
    pub(super) world: BenchWorld,
    pub(super) keep_world: bool,
    pub(super) pid: Option<i32>,
}

impl Drop for Live {
    fn drop(&mut self) {
        // A launch that failed half-way may have an app up whose pid the run never learnt: the
        // world's pid file names it (`stop_emblem` checks the process is an `emblem`).
        if let Some(pid) = self.pid.take().or_else(|| super::pid_in_file(&self.world)) {
            super::stop_emblem(pid, Duration::from_secs(10));
        }
        if self.keep_world {
            eprintln!(
                "bench: --keep-world: {} left in place",
                self.world.profile.display()
            );
            return;
        }
        for problem in self.world.remove() {
            eprintln!("bench: cleanup: {problem}");
        }
    }
}

/// `cargo xtask bench demo-local`.
pub fn main(root: &Path, opts: &Options) -> ExitCode {
    let report = run_and_save(root, opts);
    if report.pass {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

/// Runs the demo, writes `target/bench/demo-local.json` and prints the summary, as `main` does,
/// and answers the report (`daily`'s check 9 reads it).
pub(super) fn run_and_save(root: &Path, opts: &Options) -> Report {
    let report = run(root, opts);
    let out = super::bench_dir(root).map(|d| d.join("demo-local.json"));
    let text =
        serde_json::to_string_pretty(&report).unwrap_or_else(|e| format!("{{\"error\":\"{e}\"}}"));
    match out {
        Ok(path) => match std::fs::write(&path, format!("{text}\n")) {
            Ok(()) => eprintln!("bench: wrote {}", path.display()),
            Err(e) => eprintln!("bench: {}: {e}", path.display()),
        },
        Err(e) => eprintln!("bench: {e}"),
    }
    print_summary(&report);
    report
}

fn print_summary(r: &Report) {
    println!("demo-local ({}, window {}):", r.world, r.window);
    for c in r.prechecks.iter().chain(&r.checks) {
        println!(
            "  [{}] {} {}: {}",
            if c.pass { "PASS" } else { "FAIL" },
            c.id,
            c.name,
            c.detail
        );
    }
    if let Some(e) = &r.error {
        println!("  error: {e}");
    }
    println!("demo-local: {}", if r.pass { "PASS" } else { "FAIL" });
}

fn run(root: &Path, opts: &Options) -> Report {
    let mut report = Report::new("bench-?");
    if let Err(e) = run_into(root, opts, &mut report) {
        report.error = Some(e);
    }
    report.finish();
    report
}

/// The WindowServer suites that run before the demo, `(package, test target)`: each is
/// `cargo test --locked -p <package> --test <target> -- --ignored` (a `harness = false` target
/// that runs only with `--ignored`). The web engine's (R5 ruling) and the window hosting's.
pub const PRECHECKS: &[(&str, &str)] = &[("emblem-web-wk", "wk"), ("emblem-sys-mac", "window")];

/// The command line of a precheck, as the report names it.
pub fn precheck_name(package: &str, test: &str) -> String {
    format!("cargo test -p {package} --test {test} -- --ignored")
}

/// Runs one WindowServer suite (`PRECHECKS`).
fn window_precheck(root: &Path, package: &str, test: &str) -> Check {
    let mut cmd = Command::new(std::env::var("CARGO").unwrap_or_else(|_| "cargo".into()));
    cmd.args([
        "test",
        "--locked",
        "-p",
        package,
        "--test",
        test,
        "--",
        "--ignored",
    ])
    .current_dir(root);
    let name = precheck_name(package, test);
    let result = super::run_status(cmd, &name);
    Check {
        id: 0,
        name,
        pass: result.is_ok(),
        detail: result.err().unwrap_or_else(|| "ok".to_owned()),
    }
}

fn run_into(root: &Path, opts: &Options, report: &mut Report) -> Result<(), String> {
    if !opts.no_build {
        super::build_release(root)?;
    }
    for (package, test) in PRECHECKS {
        let check = window_precheck(root, package, test);
        report.prechecks.push(check);
    }
    let failed: Vec<&str> = report
        .prechecks
        .iter()
        .filter(|c| !c.pass)
        .map(|c| c.name.as_str())
        .collect();
    if !failed.is_empty() {
        return Err(format!(
            "WindowServer tests failed ({}): the demo does not run",
            failed.join("; ")
        ));
    }
    let app = super::assemble_bundle(root)?;
    let bench = super::bench_dir(root)?;
    let home = super::home()?;
    let world = BenchWorld::fresh(&home)?;
    report.world.clone_from(&world.name);
    // From here on the world folder is removed whatever happens (unless --keep-world).
    let mut live = Live {
        world: world.clone(),
        keep_world: opts.keep_world,
        pid: None,
    };
    let server = Server::start().map_err(|e| format!("fixture server: {e}"))?;
    report
        .notes
        .push(format!("fixture server on 127.0.0.1:{}", server.port()));

    // The session: 50 fixture tabs, the first selected; each URL carries the restored marker.
    let restored_marker = super::marker("restored-marker");
    let tabs: Vec<(SiteUrl, String)> = (0..RESTORED_TABS)
        .map(|i| {
            let page = if i % 2 == 0 {
                fixtures::PAGE_A
            } else {
                fixtures::PAGE_B
            };
            let url = server.url(&format!("{page}?tab={i}&{restored_marker}"));
            SiteUrl::parse(&url)
                .map(|u| (u, format!("Fixture {i}")))
                .map_err(|e| format!("{url}: {e}"))
        })
        .collect::<Result<_, _>>()?;
    {
        let store = emblem_store::Store::open(&world.profile).map_err(|e| e.to_string())?;
        store
            .seed_session_for_bench(&tabs, 0)
            .map_err(|e| e.to_string())?;
        // Dropped here: the app must get the store's lock.
    }

    let log = bench.join("demo-local-emblem.log");
    let started = super::launch_app(
        &app,
        &world,
        &[(TEST_SHIELD_EXTRA, fixtures::AD_HOST)],
        &log,
    )?;
    let (launch, mut conn, probe) = super::first_probe(&world, started, Duration::from_secs(60))?;
    let ms = |d: Option<Duration>| d.and_then(|d| u64::try_from(d.as_millis()).ok());
    report.numbers.pid_file_ms = ms(launch.pid_file);
    report.numbers.socket_file_ms = ms(launch.socket_file);
    let cold = launch.first_probe;
    let pid = super::wait_pid(&world, Duration::from_secs(5))?;
    live.pid = Some(pid);
    report.numbers.app_pid = Some(pid);
    report.numbers.app_responsible_pid = emblem_sys_mac::proc::responsible_pid(pid).ok();
    report.notes.push(format!("app stderr: {}", log.display()));

    // 2. cold start
    let budgets = Budgets::DEFAULT;
    let cold_ms = u64::try_from(cold.as_millis()).unwrap_or(u64::MAX);
    report.numbers.cold_start_ms = Some(cold_ms);
    report.check(
        2,
        measure::cold_start_ok(cold_ms, &budgets),
        format!(
            "{cold_ms} ms from `open -n -a` to the first window.probe answer (budget {} ms); \
             the pid file (process up, profile open) at {:?} ms, the socket at {:?} ms",
            budgets.cold_start_ms, report.numbers.pid_file_ms, report.numbers.socket_file_ms
        ),
    );

    // 1. restore
    let tab0 = restore_check(report, &mut conn, &probe, pid)?;

    // 7, 8. memory and CPU with the 50 restored tabs.
    std::thread::sleep(SETTLE);
    let sample = measure::sample(&System, pid, measure::CPU_WINDOW, &mut measure::sleep_wall)?;
    let own_mb = measure::mb(sample.own_bytes);
    report.numbers.own_mb = Some(round2(own_mb));
    report.numbers.total_mb = Some(round2(measure::mb(sample.total_bytes)));
    report.numbers.idle_cpu_percent = Some(round3(sample.cpu_percent));
    report.numbers.idle_cpu_total_percent = Some(round3(sample.total_cpu_percent));
    report.numbers.children.clone_from(&sample.children);
    report.numbers.footprint_top =
        footprint_breakdown(pid, &bench.join("demo-local-footprint.txt"));
    report.check(
        7,
        measure::own_within(sample.own_bytes, &budgets),
        format!(
            "own {own_mb:.1} MB (budget {} MB), total {:.1} MB with {} helper processes, window {WINDOW}",
            budgets.own_process_mb,
            measure::mb(sample.total_bytes),
            sample.children.len()
        ),
    );
    report.check(
        8,
        measure::idle_ok(sample.cpu_percent, &budgets),
        format!(
            "{:.3} % of a core over {} ms (app and helpers: {:.3} %)",
            sample.cpu_percent, sample.window_ms, sample.total_cpu_percent
        ),
    );

    // 3. pressure, with the window shown and then hidden
    let pressure = pressure_check(report, &mut conn, &server);
    let hidden = hidden_pressure_check(report, &mut conn, &server, pid, tab0);
    record(report, 3, both(pressure, hidden));
    // 4. shield
    let shield = shield_check(report, &mut conn, &server);
    record(report, 4, shield);
    // 6. crash
    let crash = crash_check(report, &mut conn, &server);
    record(report, 6, crash);
    // 5. private, last: it quits the app.
    let private = private_check(
        report,
        conn,
        &server,
        &mut live,
        &home,
        tab0,
        &restored_marker,
    );
    record(report, 5, private);
    drop(live);
    drop(server);
    Ok(())
}

/// `footprint -p <pid>` (macOS's own tool, what the memory numbers are checked against): the
/// whole output to `out`, and its first category lines.
fn footprint_breakdown(pid: i32, out: &Path) -> Vec<String> {
    let Ok(output) = Command::new("/usr/bin/footprint")
        .args(["-p", &pid.to_string()])
        .output()
    else {
        return vec!["footprint(1) could not run".to_owned()];
    };
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    let _saved = std::fs::write(out, &text);
    // The table: a dashed rule, then `<dirty> <clean> <reclaimable> <regions> <category>` lines.
    text.lines()
        .skip_while(|l| !l.trim_start().starts_with("---"))
        .skip(1)
        .take_while(|l| !l.trim().is_empty() && !l.trim_start().starts_with("---"))
        .take(8)
        .map(|l| l.split_whitespace().collect::<Vec<_>>().join(" "))
        .collect()
}

/// Records a check that returned `Ok((pass, detail))`, or failed to run (`Err`).
fn record(report: &mut Report, id: u8, result: Result<(bool, String), String>) {
    match result {
        Ok((pass, detail)) => report.check(id, pass, detail),
        Err(e) => report.check(id, false, format!("error: {e}")),
    }
}

fn round2(x: f64) -> f64 {
    (x * 100.0).round() / 100.0
}

fn round3(x: f64) -> f64 {
    (x * 1000.0).round() / 1000.0
}

/// Check 1. Answers the selected restored tab (tab 0 of the session).
fn restore_check(
    report: &mut Report,
    conn: &mut Conn,
    probe: &Value,
    pid: i32,
) -> Result<u64, String> {
    let tabs = super::probe_tabs(probe).len();
    report.numbers.restored_tabs = Some(tabs);
    let selected = probe
        .get("selected")
        .and_then(Value::as_u64)
        .ok_or_else(|| format!("no selected tab after restore: {probe}"))?;
    conn.wait_tab(selected, LOAD)?;
    // WebKit starts the page's process for the load; give the spare a moment to show too.
    std::thread::sleep(Duration::from_secs(2));
    let mem = measure::memory(&System, pid)?;
    let web = mem.count_named(WEB_CONTENT);
    report.numbers.web_content_after_restore = Some(web);
    let responsible_ok = report.numbers.app_responsible_pid == Some(pid);
    let attributed = web >= 1;
    let views = super::probe_tabs(&conn.probe()?)
        .iter()
        .filter(|t| {
            t.get("life")
                .and_then(Value::as_str)
                .is_some_and(|l| l == "active" || l == "background")
        })
        .count();
    // Only the selected tab loads at restore (R1, lazy restore).
    let pass = tabs == RESTORED_TABS
        && views == 1
        && web <= MAX_WEB_CONTENT_AT_RESTORE
        && attributed
        && responsible_ok;
    let mut detail = format!(
        "{tabs} tabs restored, {views} with a view; {web} {WEB_CONTENT} among {} processes the app \
         is responsible for ({})",
        mem.children.len(),
        mem.children
            .iter()
            .map(|c| c.name.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    );
    if !attributed {
        detail.push_str("; ATTRIBUTION FAILED: no WebContent process is attributed to the app");
    }
    if !responsible_ok {
        detail.push_str(&format!(
            "; the app's responsible pid is {:?}, not itself",
            report.numbers.app_responsible_pid
        ));
    }
    report.check(1, pass, detail);
    Ok(selected)
}

/// The `/alive` pings of each `?pressure=N` page so far.
fn alive_counts(server: &Server, tabs: usize) -> Vec<usize> {
    (0..tabs)
        .map(|i| server.count(&format!("{}?tab={i}&", fixtures::ALIVE)))
        .collect()
}

/// `to` minus `from` in whole milliseconds, `None` if it does not fit.
fn ms_between(from: Instant, to: Instant) -> Option<u64> {
    u64::try_from(to.saturating_duration_since(from).as_millis()).ok()
}

/// Per `?pressure=N` page, when each `/alive` ping reached the server, in ms from `at` (negative:
/// before it), keeping the ones from 1.5 s before `at` on.
fn alive_offsets(server: &Server, tabs: usize, at: Instant) -> Vec<Vec<i64>> {
    let timed = server.requests_timed();
    (0..tabs)
        .map(|i| {
            let prefix = format!("{}?tab={i}&", fixtures::ALIVE);
            timed
                .iter()
                .filter(|(_, path)| path.starts_with(&prefix))
                .filter_map(|(t, _)| {
                    let (sign, d) = if *t >= at {
                        (1, t.duration_since(at))
                    } else {
                        (-1, at.duration_since(*t))
                    };
                    i64::try_from(d.as_millis()).ok().map(|ms| sign * ms)
                })
                .filter(|ms| *ms >= -1500)
                .collect()
        })
        .collect()
}

/// How long after `tabs.pressureForTest` answers the quiet window of check 3 starts.
pub const PRESSURE_SETTLE: Duration = Duration::from_millis(300);
/// How long the pages must then stay silent.
pub const PRESSURE_WINDOW: Duration = Duration::from_millis(2500);

/// The pings of each page after the pressure call, from `alive_offsets` (ms from the call's
/// answer; the ones before it are not looked at), as `(settling, window)` counts: `settling` is
/// 0 to `settle_ms` (a request the page had already sent when its view went can still reach the
/// server a few ms after the call answers: counted, not judged), `window` is after `settle_ms` up
/// to `settle_ms + window_ms` (nothing may arrive: a page whose view is gone runs no timers).
pub fn split_pings(
    offsets: &[Vec<i64>],
    settle_ms: i64,
    window_ms: i64,
) -> (Vec<usize>, Vec<usize>) {
    let count = |from: i64, to: i64| -> Vec<usize> {
        offsets
            .iter()
            .map(|tab| tab.iter().filter(|ms| **ms > from && **ms <= to).count())
            .collect()
    };
    (
        offsets
            .iter()
            .map(|tab| {
                tab.iter()
                    .filter(|ms| **ms >= 0 && **ms <= settle_ms)
                    .count()
            })
            .collect(),
        count(settle_ms, settle_ms.saturating_add(window_ms)),
    )
}

/// Check 3. Three bench tabs in the background, each page pinging `/alive` while its page runs.
/// After `pressure critical`: the command says it slept all three, `probe` shows them `sleeping`
/// (the discard is observable) with no background view left, and, from `PRESSURE_SETTLE` after the
/// call's answer, no page pings for `PRESSURE_WINDOW` (a destroyed view runs no timers), while
/// each had pinged before.
///
/// The window starts `PRESSURE_SETTLE` after the answer, not at it: a ping the page had sent just
/// before its view went reaches the server a few ms after the answer (seen at +3 ms; the pings
/// before the call land as late as 4 ms before it), and counting that one as a leak made the check
/// fail now and then. Nothing is allowed in the window, and a view that is not discarded pings
/// throughout it.
fn pressure_check(
    report: &mut Report,
    conn: &mut Conn,
    server: &Server,
) -> Result<(bool, String), String> {
    const TABS: usize = 3;
    let mut ids = Vec::new();
    for i in 0..TABS {
        let id = conn.open_tab(&server.url(&format!("{}?pressure={i}", fixtures::PAGE_B)))?;
        conn.wait_tab(id, LOAD)?;
        ids.push(id);
    }
    // Long enough for each page to have pinged, even with background timers throttled to 1 s.
    std::thread::sleep(Duration::from_millis(2500));
    let before = conn.probe()?;
    let lives_before: Vec<Option<String>> =
        ids.iter().map(|id| super::life_of(&before, *id)).collect();
    let pings_before = alive_counts(server, TABS);
    let called = Instant::now();
    let slept = conn.call(
        "tabs.pressureForTest",
        json!({ "level": "critical" }),
        Duration::ZERO,
    )?;
    let answered = Instant::now();
    report.numbers.slept = slept
        .get("slept")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_u64).collect())
        .unwrap_or_default();
    // The discard has to be observable before the window starts: every bench tab `sleeping`.
    let sleeping = |p: &Value| {
        ids.iter()
            .all(|id| super::life_of(p, *id).as_deref() == Some("sleeping"))
    };
    let mut after = conn.probe()?;
    report.numbers.pressure_call_ms = ms_between(called, answered);
    report.numbers.probe_after_pressure_ms = ms_between(answered, Instant::now());
    let seen = poll(Duration::from_secs(5), || {
        after = conn.probe().unwrap_or_else(|_| after.clone());
        sleeping(&after)
    });
    // Then at least `PRESSURE_SETTLE` after the answer.
    std::thread::sleep(PRESSURE_SETTLE.saturating_sub(answered.elapsed()));
    let after = conn.probe()?;
    let baseline = Instant::now();
    let settle_ms = ms_between(answered, baseline).unwrap_or(0);
    report.numbers.pressure_settle_ms = Some(settle_ms);
    let lives_after: Vec<Option<String>> =
        ids.iter().map(|id| super::life_of(&after, *id)).collect();
    let background_left = super::probe_tabs(&after)
        .iter()
        .filter(|t| t.get("life").and_then(Value::as_str) == Some("background"))
        .count();
    // The window runs from the baseline for `PRESSURE_WINDOW`.
    std::thread::sleep(PRESSURE_WINDOW);
    report.numbers.alive_offsets_ms = alive_offsets(server, TABS, answered);
    let (settling, window) = split_pings(
        &report.numbers.alive_offsets_ms,
        i64::try_from(settle_ms).unwrap_or(i64::MAX),
        i64::try_from(PRESSURE_WINDOW.as_millis()).unwrap_or(i64::MAX),
    );
    report.numbers.alive_pings_before.clone_from(&pings_before);
    report.numbers.alive_pings_after.clone_from(&window);
    report.numbers.alive_pings_settling.clone_from(&settling);
    let all_were_background = lives_before
        .iter()
        .all(|l| l.as_deref() == Some("background"));
    let all_sleeping = seen && lives_after.iter().all(|l| l.as_deref() == Some("sleeping"));
    let slept_all = ids.iter().all(|id| report.numbers.slept.contains(id));
    let alive_before = pings_before.iter().all(|n| *n > 0);
    let silent_after = window.iter().all(|n| *n == 0);
    // Back to normal for the checks after this one.
    conn.call(
        "tabs.pressureForTest",
        json!({ "level": "normal" }),
        Duration::ZERO,
    )?;
    Ok((
        all_were_background
            && all_sleeping
            && background_left == 0
            && slept_all
            && alive_before
            && silent_after,
        format!(
            "bench tabs {ids:?}: {lives_before:?} -> {lives_after:?}; slept {:?} (all three: \
             {slept_all}); {background_left} background views left; /alive pings before {pings_before:?}; \
             after the call: {settling:?} reached the server in the first {settle_ms} ms (already \
             sent when the view went; not judged), {window:?} in the {} ms after that (must be \
             0); probe answered",
            report.numbers.slept,
            PRESSURE_WINDOW.as_millis()
        ),
    ))
}

/// Check 3 with the window hidden (the P2 final review's re-verification, Task 17): GPUI paints
/// nothing while the app is hidden, and a view that had been placed in the window used to live on
/// until the next paint (I1). A fourth bench tab is selected (placed in the window and painted),
/// the restored tab `back_to` is selected again, the app is hidden (`set_hidden`), and then
/// `pressure critical`: the tab must be `sleeping` and its page silent in the same window as the
/// visible variant, with the app still hidden. The app is shown again afterwards.
fn hidden_pressure_check(
    report: &mut Report,
    conn: &mut Conn,
    server: &Server,
    pid: i32,
    back_to: u64,
) -> Result<(bool, String), String> {
    // `?pressure=3`: after the visible variant's three pages.
    const PAGE: usize = 3;
    let id = conn.open_tab(&server.url(&format!("{}?pressure={PAGE}", fixtures::PAGE_B)))?;
    conn.wait_tab(id, LOAD)?;
    conn.select(id)?;
    // On screen long enough to be placed in the window and painted.
    std::thread::sleep(Duration::from_millis(1500));
    conn.select(back_to)?;
    std::thread::sleep(Duration::from_millis(500));
    let hidden = set_hidden(pid, true)?;
    // Long enough for the page to ping again as a background tab of a hidden app (timers
    // throttled to 1 s at worst).
    std::thread::sleep(Duration::from_millis(2500));
    let before = alive_counts(server, PAGE + 1)
        .get(PAGE)
        .copied()
        .unwrap_or(0);
    let life_before = super::life_of(&conn.probe()?, id);
    let result = (|| -> Result<HiddenAfter, String> {
        conn.call(
            "tabs.pressureForTest",
            json!({ "level": "critical" }),
            Duration::ZERO,
        )?;
        let answered = Instant::now();
        let mut after = conn.probe()?;
        poll(Duration::from_secs(5), || {
            after = conn.probe().unwrap_or_else(|_| after.clone());
            super::life_of(&after, id).as_deref() == Some("sleeping")
        });
        std::thread::sleep(PRESSURE_SETTLE.saturating_sub(answered.elapsed()));
        let settle_ms = ms_between(answered, Instant::now()).unwrap_or(0);
        let life_after = super::life_of(&conn.probe()?, id);
        std::thread::sleep(PRESSURE_WINDOW);
        let offsets = alive_offsets(server, PAGE + 1, answered);
        let mine = offsets.get(PAGE).cloned().unwrap_or_default();
        let (settling, window) = split_pings(
            &[mine],
            i64::try_from(settle_ms).unwrap_or(i64::MAX),
            i64::try_from(PRESSURE_WINDOW.as_millis()).unwrap_or(i64::MAX),
        );
        Ok(HiddenAfter {
            life_after,
            settling,
            window,
            settle_ms,
        })
    })();
    let still_hidden = is_hidden(pid).unwrap_or(false);
    // Shown again and back to normal for the checks after this one, whatever happened.
    let shown = set_hidden(pid, false);
    let normal = conn.call(
        "tabs.pressureForTest",
        json!({ "level": "normal" }),
        Duration::ZERO,
    );
    let HiddenAfter {
        life_after,
        settling,
        window,
        settle_ms,
    } = result?;
    shown?;
    normal?;
    let after = window.first().copied().unwrap_or(0);
    report.numbers.hidden_pings_before = Some(before);
    report.numbers.hidden_pings_after = Some(after);
    report.numbers.hidden_throughout = Some(hidden && still_hidden);
    let sleeping = life_after.as_deref() == Some("sleeping");
    Ok((
        hidden && still_hidden && before > 0 && sleeping && after == 0,
        format!(
            "hidden window: tab {id} was selected, then left ({life_before:?}); app hidden: \
             {hidden}, still hidden at the end: {still_hidden}; /alive pings before {before}, \
             {settling:?} in the first {settle_ms} ms (not judged), {after} in the {} ms after \
             (must be 0); life after: {life_after:?}",
            PRESSURE_WINDOW.as_millis()
        ),
    ))
}

/// What `hidden_pressure_check` read after the pressure call.
struct HiddenAfter {
    life_after: Option<String>,
    settling: Vec<usize>,
    window: Vec<usize>,
    settle_ms: u64,
}

/// The two halves of check 3 as one result: both must pass; an error in either is the check's.
fn both(
    a: Result<(bool, String), String>,
    b: Result<(bool, String), String>,
) -> Result<(bool, String), String> {
    match (a, b) {
        (Ok((pa, da)), Ok((pb, db))) => Ok((pa && pb, format!("{da}; {db}"))),
        (Err(e), Ok((_, d))) | (Ok((_, d)), Err(e)) => Err(format!("{e}; {d}")),
        (Err(ea), Err(eb)) => Err(format!("{ea}; {eb}")),
    }
}

/// Hides (or shows) the app `pid` as its own Hide command does (`NSRunningApplication.hide` /
/// `unhide`), through `osascript`'s JavaScript bridge to AppKit; then whether it is hidden (or
/// shown) now. Hiding another app needs no Accessibility permission. Only the bench's own app is
/// ever named.
fn set_hidden(pid: i32, hidden: bool) -> Result<bool, String> {
    let verb = if hidden { "hide" } else { "unhide" };
    let script = format!(
        "ObjC.import('AppKit'); var app = $.NSRunningApplication.runningApplicationWithProcessIdentifier({pid}); \
         if (!app || app.isNil()) {{ 'none' }} else {{ app.{verb}; delay(0.5); String(app.hidden) }}"
    );
    let answer = osascript(&script)?;
    match answer.as_str() {
        "true" => Ok(hidden),
        "false" => Ok(!hidden),
        other => Err(format!("osascript {verb} of pid {pid}: {other:?}")),
    }
}

/// Is the app `pid` hidden now (`NSRunningApplication.hidden`)?
fn is_hidden(pid: i32) -> Result<bool, String> {
    let script = format!(
        "ObjC.import('AppKit'); var app = $.NSRunningApplication.runningApplicationWithProcessIdentifier({pid}); \
         (!app || app.isNil()) ? 'none' : String(app.hidden)"
    );
    match osascript(&script)?.as_str() {
        "true" => Ok(true),
        "false" => Ok(false),
        other => Err(format!("osascript hidden of pid {pid}: {other:?}")),
    }
}

/// Runs `script` with `osascript -l JavaScript`: its output, trimmed.
fn osascript(script: &str) -> Result<String, String> {
    let out = std::process::Command::new("/usr/bin/osascript")
        .args(["-l", "JavaScript", "-e", script])
        .output()
        .map_err(|e| format!("osascript: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "osascript: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

fn shield_check(
    report: &mut Report,
    conn: &mut Conn,
    server: &Server,
) -> Result<(bool, String), String> {
    let id = conn.open_tab(&server.url(fixtures::AD_PAGE))?;
    conn.wait_tab(id, LOAD)?;
    // The page's scripts are fetched during the load; a moment more for a straggler.
    std::thread::sleep(Duration::from_millis(1500));
    let page = server.saw_path(fixtures::AD_PAGE);
    let first = server.saw_path(fixtures::FIRST_PARTY_SCRIPT);
    let ads = server.count(fixtures::AD_SCRIPT);
    let control = server.count(fixtures::CONTROL_SCRIPT);
    report.numbers.ad_script_requests = ads;
    report.numbers.control_script_requests = control;
    Ok((
        page && first && control > 0 && ads == 0,
        format!(
            "server saw {}: {page}, {}: {first}, http://{}{}: {control}, http://{}{}: {ads} \
             (Shield extra list: {})",
            fixtures::AD_PAGE,
            fixtures::FIRST_PARTY_SCRIPT,
            fixtures::CONTROL_HOST,
            fixtures::CONTROL_SCRIPT,
            fixtures::AD_HOST,
            fixtures::AD_SCRIPT,
            fixtures::AD_HOST
        ),
    ))
}

/// Polls `f` every 100 ms until it is true or `within` has passed.
pub(super) fn poll(within: Duration, mut f: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + within;
    loop {
        if f() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn crash_check(
    report: &mut Report,
    conn: &mut Conn,
    server: &Server,
) -> Result<(bool, String), String> {
    let marker = super::marker("crash");
    let id = conn.open_tab(&server.url(&format!("{}?{marker}", fixtures::PAGE_A)))?;
    conn.wait_tab(id, LOAD)?;
    conn.select(id)?;
    // A frame for the view to be on screen.
    std::thread::sleep(Duration::from_millis(500));
    let selected_life = super::life_of(&conn.probe()?, id);

    conn.call("tab.crashForTest", json!({ "id": id }), Duration::ZERO)?;
    let reloaded = poll(Duration::from_secs(10), || server.count(&marker) >= 2);
    if reloaded {
        conn.wait_tab(id, LOAD)?;
    }
    let after_first = super::life_of(&conn.probe()?, id);

    conn.call("tab.crashForTest", json!({ "id": id }), Duration::ZERO)?;
    let mut after_second = None;
    let crashed = poll(Duration::from_secs(10), || {
        after_second = conn.probe().ok().and_then(|p| super::life_of(&p, id));
        after_second.as_deref() == Some("crashed")
    });
    // Long enough for a reload loop to show itself.
    std::thread::sleep(Duration::from_secs(3));
    let requests = server.count(&marker);
    report.numbers.crash_page_requests = Some(requests);
    let window_works = conn.probe().is_ok();
    let pass = reloaded
        && after_first.as_deref() == Some("active")
        && crashed
        && requests == 2
        && window_works;
    Ok((
        pass,
        format!(
            "tab {id} selected ({selected_life:?}); crash 1: reloaded {reloaded}, life {after_first:?}; \
             crash 2: life {after_second:?}; {requests} requests for the page (1 load + 1 reload \
             expected); probe answers after: {window_works}"
        ),
    ))
}

/// Check 5. First a positive control: restored tab 0 (a user tab) is navigated to a page with a
/// fresh control marker, which the session and the history must keep. Then a private tab loads
/// a page with the private marker. After the quit, every byte of the world folder, its WebKit
/// store and the bundle's own folders is read: the control marker must be in the world folder
/// and in the world's WebKit store (both pages write their marker to `localStorage`,
/// `?store=`), the private marker nowhere (`private_verdict`).
fn private_check(
    report: &mut Report,
    mut conn: Conn,
    server: &Server,
    live: &mut Live,
    home: &Path,
    tab0: u64,
    restored_marker: &str,
) -> Result<(bool, String), String> {
    let control = super::marker("control-marker");
    conn.call(
        "tab.navigate",
        json!({ "id": tab0, "url": server.url(&format!("{}?store={control}", fixtures::PAGE_A)) }),
        Duration::ZERO,
    )?;
    // `tab.wait` answers at once for a tab that is still on its old, loaded page: wait for the
    // request first.
    let control_loaded = poll(Duration::from_secs(10), || server.count(&control) > 0);
    conn.wait_tab(tab0, LOAD)?;

    let marker = super::marker("private-marker");
    let opened = conn.call(
        "tab.new",
        json!({ "url": server.url(&format!("{}?store={marker}", fixtures::PAGE_A)), "private": true }),
        Duration::ZERO,
    )?;
    let id = opened
        .get("id")
        .and_then(Value::as_u64)
        .ok_or_else(|| format!("tab.new answered {opened}"))?;
    conn.wait_tab(id, LOAD)?;
    let loaded = server.count(&marker) > 0;
    // The writer writes at most once a second: let anything it holds reach the disk.
    std::thread::sleep(Duration::from_millis(2500));
    drop(conn);
    let pid = live.pid.take().ok_or("no app to quit")?;
    let clean = super::stop(pid, Duration::from_secs(10));
    // Its WebKit processes write their stores as they go; give them a moment to finish.
    std::thread::sleep(Duration::from_secs(2));

    let world = &live.world;
    let mut roots = vec![world.profile.clone(), world.webkit_store.clone()];
    // The bundle's own folders, shared by every world of this bundle id: a hit there is ours too
    // (the marker is new to this run).
    let lib = home.join("Library");
    roots.push(lib.join("Caches").join(BENCH_BUNDLE_ID));
    roots.push(lib.join("HTTPStorages").join(BENCH_BUNDLE_ID));
    roots.push(
        lib.join("Saved Application State")
            .join(format!("{BENCH_BUNDLE_ID}.savedState")),
    );
    report.numbers.scan_roots = roots
        .iter()
        .map(|r| ScanRoot {
            path: r.display().to_string(),
            existed: r.exists(),
        })
        .collect();
    let found = scan(&roots, &[&marker, &control, restored_marker]);
    let shown = |i: usize| -> Vec<String> {
        found
            .hits
            .get(i)
            .map(|h| h.iter().map(|p| p.display().to_string()).collect())
            .unwrap_or_default()
    };
    let private_hits = shown(0);
    let control_hits = shown(1);
    let restored_hits = shown(2);
    report.numbers.scanned_files = found.files;
    report.numbers.scanned_bytes = found.bytes;
    report
        .numbers
        .private_marker_files
        .clone_from(&private_hits);
    report
        .numbers
        .control_marker_files
        .clone_from(&control_hits);
    report
        .numbers
        .restored_marker_files
        .clone_from(&restored_hits);
    let control_in_world = control_hits
        .iter()
        .any(|p| Path::new(p).starts_with(&world.profile));
    let control_in_webkit = control_hits
        .iter()
        .any(|p| Path::new(p).starts_with(&world.webkit_store));
    let existed: Vec<String> = report
        .numbers
        .scan_roots
        .iter()
        .map(|r| {
            format!(
                "{}: {}",
                r.path,
                if r.existed { "scanned" } else { "absent" }
            )
        })
        .collect();
    Ok((
        private_verdict(
            control_loaded,
            loaded,
            &private_hits,
            &control_hits,
            &world.profile,
            &world.webkit_store,
        ),
        format!(
            "control: tab {tab0} navigated to its marker page: {control_loaded}, marker in {} \
             files (in the world folder: {control_in_world}, in its WebKit store: \
             {control_in_webkit}); private tab {id} loaded its marker \
             page: {loaded}, marker in {} files; quit with SIGTERM (exited on TERM: {clean}); \
             scanned {} files, {} bytes; roots: {}",
            control_hits.len(),
            private_hits.len(),
            found.files,
            found.bytes,
            existed.join("; ")
        ),
    ))
}

/// Check 5's verdict: both pages loaded, the private marker in no file, and the control marker
/// in the world folder and in the world's WebKit store (positive controls: the scan reads both).
fn private_verdict(
    control_loaded: bool,
    loaded: bool,
    private_hits: &[String],
    control_hits: &[String],
    profile: &Path,
    webkit_store: &Path,
) -> bool {
    let under = |root: &Path| control_hits.iter().any(|p| Path::new(p).starts_with(root));
    control_loaded && loaded && private_hits.is_empty() && under(profile) && under(webkit_store)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Task 17: check 5's positive controls. The control marker must be found in the world folder
    /// (the session) and in the world's WebKit store (the page wrote it to `localStorage`), so the
    /// scan is shown to read both; the private marker nowhere.
    #[test]
    fn check_5_needs_the_control_in_the_world_folder_and_in_the_webkit_store() {
        let profile = Path::new("/h/Library/Application Support/Emblem (bench-1)");
        let store = Path::new("/h/Library/WebKit/app.emblem.Emblem.bench/WebsiteDataStore/u");
        let in_world = profile.join("emblem.redb").display().to_string();
        let in_store = store
            .join("Origins/x/LocalStorage/localstorage.sqlite3")
            .display()
            .to_string();
        let verdict = |control: &[String], private: &[String]| {
            private_verdict(true, true, private, control, profile, store)
        };
        assert!(verdict(&[in_world.clone(), in_store.clone()], &[]));
        assert!(
            !verdict(std::slice::from_ref(&in_world), &[]),
            "not seen in the WebKit store"
        );
        assert!(
            !verdict(std::slice::from_ref(&in_store), &[]),
            "not seen in the world folder"
        );
        assert!(!verdict(
            &[in_world.clone(), in_store.clone()],
            std::slice::from_ref(&in_store)
        ));
        assert!(!private_verdict(
            false,
            true,
            &[],
            &[in_world.clone(), in_store.clone()],
            profile,
            store
        ));
        // The fixture page writes the `store` value to `localStorage`.
        assert!(super::fixtures::PAGE_A_STORES.contains("localStorage.setItem"));
    }

    #[test]
    fn scan_finds_marker_in_bytes() {
        let dir = std::env::temp_dir().join(format!("emblem-bench-scan-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("deep/er")).unwrap();
        let marker = "private-marker-1234abcd";
        // In the middle of binary bytes, as a redb page would hold it.
        let mut bytes = vec![0_u8, 159, 146, 150, 255];
        bytes.extend_from_slice(format!("{{\"url\":\"http://x/?{marker}\"}}").as_bytes());
        bytes.extend_from_slice(&[0, 1, 2]);
        std::fs::write(dir.join("deep/er/emblem.redb"), &bytes).unwrap();
        // UTF-16LE, as some stores keep text.
        std::fs::write(dir.join("deep/utf16.db"), utf16le("other-marker-99")).unwrap();
        std::fs::write(dir.join("plain.txt"), b"nothing here").unwrap();
        // A link is not followed.
        std::os::unix::fs::symlink(dir.join("deep/er/emblem.redb"), dir.join("link")).unwrap();

        let found = scan(
            &[dir.clone(), dir.join("missing")],
            &[marker, "other-marker-99", "absent-marker"],
        );
        assert_eq!(found.files, 3);
        assert_eq!(found.hits[0], [dir.join("deep/er/emblem.redb")]);
        assert_eq!(found.hits[1], [dir.join("deep/utf16.db")]);
        assert!(found.hits[2].is_empty());
        assert!(contains(b"abc", b"bc"));
        assert!(!contains(b"abc", b""));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    const CANNED: &str = r#"{
      "command": "demo-local",
      "world": "bench-42",
      "window": "1200x800 pt",
      "budgets": { "own_process_mb": 60, "idle_cpu_below_percent": 0.5, "cold_start_ms": 200 },
      "prechecks": [ { "id": 0, "name": "wk", "pass": true, "detail": "ok" } ],
      "numbers": { "app_pid": 42, "cold_start_ms": 180, "own_mb": 55.5, "total_mb": 140.0,
                   "idle_cpu_percent": 0.01, "restored_tabs": 50, "web_content_after_restore": 1 },
      "checks": [
        { "id": 1, "name": "restore", "pass": true, "detail": "" },
        { "id": 2, "name": "cold", "pass": true, "detail": "" },
        { "id": 3, "name": "pressure", "pass": true, "detail": "" },
        { "id": 4, "name": "shield", "pass": true, "detail": "" },
        { "id": 5, "name": "private", "pass": true, "detail": "" },
        { "id": 6, "name": "crash", "pass": true, "detail": "" },
        { "id": 7, "name": "own", "pass": true, "detail": "" },
        { "id": 8, "name": "cpu", "pass": true, "detail": "" }
      ],
      "pass": true,
      "error": null,
      "notes": []
    }"#;

    /// M2: both WindowServer suites gate the demo.
    #[test]
    fn both_window_server_suites_are_prechecks() {
        assert_eq!(
            PRECHECKS,
            [("emblem-web-wk", "wk"), ("emblem-sys-mac", "window")]
        );
        assert_eq!(
            precheck_name("emblem-sys-mac", "window"),
            "cargo test -p emblem-sys-mac --test window -- --ignored"
        );
        // Each names a `harness = false` test target of its package.
        let root = crate::repo_root();
        for (package, test) in PRECHECKS {
            let dir = root.join("crates").join(package);
            let manifest = std::fs::read_to_string(dir.join("Cargo.toml")).unwrap();
            assert!(
                manifest.contains(&format!("name = \"{test}\""))
                    && manifest.contains("harness = false"),
                "{package}: no harness = false target `{test}`"
            );
            assert!(dir.join("tests").join(format!("{test}.rs")).is_file());
        }
    }

    /// One page that pings every 450 ms (as the throttled fixture page does in the background)
    /// until `until_ms` after the call's answer, from `first_ms` (negative: before it).
    fn pings(first_ms: i64, until_ms: i64) -> Vec<i64> {
        (0..)
            .map(|k| first_ms + k * 450)
            .take_while(|ms| *ms <= until_ms)
            .collect()
    }

    #[test]
    fn a_ping_already_in_flight_when_the_view_went_is_settling_and_not_judged() {
        // The case that made check 3 fail now and then: the last ping reached the server 3 ms
        // after the call's answer (seen live), and nothing after it.
        let offsets = vec![
            vec![-1327, -880, -79],
            vec![-1282, -831, 3],
            vec![-1499, -1247, -798],
        ];
        let (settling, window) = split_pings(&offsets, 300, 2500);
        assert_eq!(settling, [0, 1, 0]);
        assert_eq!(window, [0, 0, 0]);
        // Pings before the call are not looked at, whatever they are.
        let (settling, window) = split_pings(&[vec![-4, -1, -1500]], 300, 2500);
        assert_eq!((settling, window), (vec![0], vec![0]));
        // Exactly at the end of the settle is still settling; one ms later it is judged.
        let (settling, window) = split_pings(&[vec![300], vec![301]], 300, 2500);
        assert_eq!((settling, window), (vec![1, 0], vec![0, 1]));
    }

    #[test]
    fn a_ping_after_the_settle_fails_check_three() {
        // A page that kept running for 350 ms after the call: not an in-flight request.
        let (_, window) = split_pings(&[vec![-100, 350]], 300, 2500);
        assert_eq!(window, [1]);
        assert!(!window.iter().all(|n| *n == 0));
        // The very end of the window counts, and what comes after it does not.
        let (_, window) = split_pings(&[vec![2800], vec![2801]], 300, 2500);
        assert_eq!(window, [1, 0]);
    }

    #[test]
    fn views_that_are_not_discarded_keep_pinging_and_fail_check_three() {
        // No discard: the page pings every 450 ms for the whole 2.5 s and beyond.
        let offsets = vec![pings(-900, 4000), pings(-450, 4000), pings(-300, 4000)];
        let (settling, window) = split_pings(&offsets, 300, 2500);
        assert!(window.iter().all(|n| *n >= 5), "{window:?}");
        assert!(window.iter().any(|n| *n > 0));
        // A view that lives on for a second after the call fails as well.
        let (_, window) = split_pings(&[pings(-100, 1000)], 300, 2500);
        assert!(window[0] >= 1, "{window:?}");
        // Settling alone never decides: it is what a discarded page may still deliver.
        assert!(settling.iter().all(|n| *n <= 1));
    }

    #[test]
    fn demo_local_report_shape() {
        let mut r: Report = serde_json::from_str(CANNED).unwrap();
        assert_eq!(r.checks.len(), 8);
        assert_eq!(r.numbers.own_mb, Some(55.5));
        // Fields the canned report leaves out take their defaults.
        assert!(r.numbers.children.is_empty());
        r.finish();
        assert!(r.pass);
        // It writes back as the same shape.
        let again: Report = serde_json::from_str(&serde_json::to_string(&r).unwrap()).unwrap();
        assert_eq!(again, r);
        // One failed check fails the report; a missing one is filled in as failed.
        r.check(4, false, "ad.js was requested");
        r.checks.retain(|c| c.id != 8);
        r.finish();
        assert!(!r.pass);
        assert_eq!(
            r.checks.iter().map(|c| c.id).collect::<Vec<_>>(),
            [1, 2, 3, 4, 5, 6, 7, 8]
        );
        assert!(r.checks[7].detail.starts_with("not run"));
        // A failed precheck fails it too.
        let mut r: Report = serde_json::from_str(CANNED).unwrap();
        r.prechecks[0].pass = false;
        r.finish();
        assert!(!r.pass);
    }

    #[test]
    fn a_report_over_budget_fails() {
        // What `run_into` records for the Task 17 numbers: 84 MB own, 1 % CPU, 450 ms.
        let b = Budgets::DEFAULT;
        let mut r = Report::new("bench-1");
        r.prechecks.push(Check {
            id: 0,
            name: "wk".into(),
            pass: true,
            detail: String::new(),
        });
        for (id, _) in CHECKS {
            r.check(id, true, "");
        }
        r.check(7, measure::own_within(84 * measure::MB, &b), "84 MB");
        r.check(8, measure::idle_ok(1.0, &b), "1 %");
        r.check(2, measure::cold_start_ok(450, &b), "450 ms");
        r.finish();
        assert!(!r.pass);
        let failed: Vec<u8> = r.checks.iter().filter(|c| !c.pass).map(|c| c.id).collect();
        assert_eq!(failed, [2, 7, 8]);
        assert_eq!(r.budgets.own_process_mb, 60);
        assert!((r.budgets.idle_cpu_below_percent - 0.5).abs() < 1e-12);
    }
}
