//! `cargo xtask bench footprint`: the app's own footprint over many launches, as a distribution,
//! and (`--smoke`) a resize and scroll smoke test of the window. It is how a change to the
//! drawing (the drawable count, `apps/emblem` `ui::window::DRAWABLES`) is measured: one build per
//! setting, `--runs 10` each, compare the medians and the p90s.
//!
//! Each run is demo-local's restore in a fresh world `bench-<pid>-<run>`: 50 fixture tabs seeded
//! (the first selected), the bundle launched with `open -n -a`, the selected tab loaded, 10 s to
//! settle, then `phys_footprint` of the app and of its children, and the `IOSurface` line of
//! `footprint -p`. The app is stopped and the world removed before the next run.
//!
//! `--smoke` (first run only, after the measurement): the window is resized from the script
//! socket (`window.resizeForTest`, test worlds only) to 900×600 and screenshotted; then a long
//! page that scrolls itself (`/long.html?scroll=1`) is opened, selected, scrolled and
//! screenshotted; then the window goes to 1400×900 and the footprint is read once more. The
//! pictures are `target/bench/smoke-<label>-*.png` (`screencapture -l` of the app's window, found
//! by its owner pid with `CGWindowListCopyWindowInfo`).

use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::time::Duration;

use emblem_primitives::SiteUrl;
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::fixtures::{self, Server};
use super::measure::{self, System};
use super::{BenchWorld, Conn, Options};

/// How long the app settles before it is measured (as in demo-local).
const SETTLE: Duration = Duration::from_secs(10);
const LOAD: Duration = Duration::from_secs(20);

/// One launch's numbers.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Run {
    pub world: String,
    pub own_mb: f64,
    pub total_mb: f64,
    /// `footprint -p`'s IOSurface line (dirty size, regions), if it had one.
    pub iosurface: Option<String>,
}

/// min, median, p90, max.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Spread {
    pub n: usize,
    pub min: f64,
    pub median: f64,
    pub p90: f64,
    pub max: f64,
}

/// The nearest-rank percentile `p` (0 to 100) of `sorted`, which is not empty.
fn rank(sorted: &[f64], p: usize) -> f64 {
    let n = sorted.len();
    // Nearest rank: ceil(p/100 × n), 1-based.
    let k = (p * n).div_ceil(100).clamp(1, n);
    sorted.get(k - 1).copied().unwrap_or(f64::NAN)
}

/// The spread of `values`; `None` for no values.
pub fn spread(values: &[f64]) -> Option<Spread> {
    if values.is_empty() {
        return None;
    }
    let mut v = values.to_vec();
    v.sort_by(f64::total_cmp);
    let n = v.len();
    let median = if n % 2 == 1 {
        v.get(n / 2).copied().unwrap_or(f64::NAN)
    } else {
        let lo = v.get(n / 2 - 1).copied().unwrap_or(f64::NAN);
        let hi = v.get(n / 2).copied().unwrap_or(f64::NAN);
        f64::midpoint(lo, hi)
    };
    Some(Spread {
        n,
        min: v.first().copied().unwrap_or(f64::NAN),
        median,
        p90: rank(&v, 90),
        max: v.last().copied().unwrap_or(f64::NAN),
    })
}

/// `target/bench/footprint-<label>.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FootprintReport {
    pub label: String,
    pub window: String,
    pub runs: Vec<Run>,
    pub own_mb: Option<Spread>,
    pub total_mb: Option<Spread>,
    pub errors: Vec<String>,
    pub smoke: Vec<String>,
}

/// `cargo xtask bench footprint`.
pub fn main(root: &Path, opts: &Options) -> ExitCode {
    let mut report = FootprintReport {
        label: opts.label.clone(),
        window: super::demo_local::WINDOW.to_owned(),
        runs: Vec::new(),
        own_mb: None,
        total_mb: None,
        errors: Vec::new(),
        smoke: Vec::new(),
    };
    if let Err(e) = run(root, opts, &mut report) {
        report.errors.push(e);
    }
    let own: Vec<f64> = report.runs.iter().map(|r| r.own_mb).collect();
    let total: Vec<f64> = report.runs.iter().map(|r| r.total_mb).collect();
    report.own_mb = spread(&own);
    report.total_mb = spread(&total);
    for r in &report.runs {
        println!(
            "  {}: own {:.1} MB, total {:.1} MB, IOSurface {}",
            r.world,
            r.own_mb,
            r.total_mb,
            r.iosurface.as_deref().unwrap_or("—")
        );
    }
    if let Some(s) = &report.own_mb {
        println!(
            "footprint {}: own MB over {} runs: min {:.1}, median {:.1}, p90 {:.1}, max {:.1}",
            report.label, s.n, s.min, s.median, s.p90, s.max
        );
    }
    for line in report.smoke.iter().chain(&report.errors) {
        println!("  {line}");
    }
    if let Ok(dir) = super::bench_dir(root) {
        let path = dir.join(format!("footprint-{}.json", report.label));
        let text = serde_json::to_string_pretty(&report).unwrap_or_default();
        match std::fs::write(&path, format!("{text}\n")) {
            Ok(()) => eprintln!("bench: wrote {}", path.display()),
            Err(e) => eprintln!("bench: {}: {e}", path.display()),
        }
    }
    if report.errors.is_empty() && report.runs.len() == opts.runs {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

fn run(root: &Path, opts: &Options, report: &mut FootprintReport) -> Result<(), String> {
    if !opts.no_build {
        super::build_release(root)?;
    }
    let app = super::assemble_bundle(root)?;
    let bench = super::bench_dir(root)?;
    let home = super::home()?;
    let server = Server::start().map_err(|e| format!("fixture server: {e}"))?;
    for i in 0..opts.runs {
        let name = format!("bench-{}-{i}", std::process::id());
        let world = BenchWorld::fresh_named(&home, &name)?;
        let smoke = opts.smoke && i == 0;
        match one_run(&app, &bench, &world, &server, smoke, report) {
            Ok(run) => report.runs.push(run),
            Err(e) => report.errors.push(format!("{name}: {e}")),
        }
    }
    Ok(())
}

/// The app of one run and its world, stopped and removed whatever happens.
struct Guard {
    world: BenchWorld,
    pid: Option<i32>,
}

impl Drop for Guard {
    fn drop(&mut self) {
        if let Some(pid) = self.pid.take().or_else(|| super::pid_in_file(&self.world)) {
            super::stop_emblem(pid, Duration::from_secs(10));
        }
        for problem in self.world.remove() {
            eprintln!("bench: cleanup: {problem}");
        }
    }
}

fn one_run(
    app: &Path,
    bench: &Path,
    world: &BenchWorld,
    server: &Server,
    smoke: bool,
    report: &mut FootprintReport,
) -> Result<Run, String> {
    let mut guard = Guard {
        world: world.clone(),
        pid: None,
    };
    let tabs: Vec<(SiteUrl, String)> = (0..super::demo_local::RESTORED_TABS)
        .map(|i| {
            let url = server.url(&format!("{}?tab={i}", fixtures::PAGE_A));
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
    }
    let log = bench.join("footprint-emblem.log");
    let started = super::launch_app(app, world, &[], &log)?;
    let (_, mut conn, probe) = super::first_probe(world, started, Duration::from_secs(60))?;
    let pid = super::wait_pid(world, Duration::from_secs(5))?;
    guard.pid = Some(pid);
    if let Some(selected) = probe.get("selected").and_then(serde_json::Value::as_u64) {
        conn.wait_tab(selected, LOAD)?;
    }
    std::thread::sleep(SETTLE);
    let mem = measure::memory(&System, pid)?;
    let run = Run {
        world: world.name.clone(),
        own_mb: round1(measure::mb(mem.own_bytes)),
        total_mb: round1(measure::mb(mem.total_bytes)),
        iosurface: iosurface(pid),
    };
    if smoke {
        let label = report.label.clone();
        match smoke_test(&mut conn, server, bench, pid, &label) {
            Ok(lines) => report.smoke.extend(lines),
            Err(e) => report.smoke.push(format!("smoke test FAILED: {e}")),
        }
    }
    drop(conn);
    drop(guard);
    Ok(run)
}

fn round1(x: f64) -> f64 {
    (x * 10.0).round() / 10.0
}

/// `footprint -p <pid>`'s IOSurface line, its blanks squeezed.
fn iosurface(pid: i32) -> Option<String> {
    let out = Command::new("/usr/bin/footprint")
        .args(["-p", &pid.to_string()])
        .output()
        .ok()?;
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .find(|l| l.trim_end().ends_with("IOSurface"))
        .map(|l| l.split_whitespace().collect::<Vec<_>>().join(" "))
}

/// The JXA script that lists a process's on-screen windows: `<id> <layer> <width> <height>`.
const WINDOW_LIST_JS: &str = r#"ObjC.import('CoreGraphics');
function run(argv) {
  const want = parseInt(argv[0], 10);
  const list = ObjC.castRefToObject($.CGWindowListCopyWindowInfo($.kCGWindowListOptionOnScreenOnly, 0));
  const out = [];
  for (let i = 0; i < list.count; i++) {
    const w = list.objectAtIndex(i);
    if (w.objectForKey('kCGWindowOwnerPID').js !== want) continue;
    const b = w.objectForKey('kCGWindowBounds');
    out.push([w.objectForKey('kCGWindowNumber').js, w.objectForKey('kCGWindowLayer').js,
              b.objectForKey('Width').js, b.objectForKey('Height').js].join(' '));
  }
  return out.join('\n');
}
"#;

/// The app's main window: the largest window of layer 0 that `pid` owns on screen, with its
/// size in points.
fn main_window(pid: i32, bench: &Path) -> Result<(u64, f64, f64), String> {
    let script = bench.join("window-list.js");
    std::fs::write(&script, WINDOW_LIST_JS).map_err(|e| format!("{}: {e}", script.display()))?;
    let out = Command::new("/usr/bin/osascript")
        .args(["-l", "JavaScript"])
        .arg(&script)
        .arg(pid.to_string())
        .output()
        .map_err(|e| format!("osascript: {e}"))?;
    let text = String::from_utf8_lossy(&out.stdout);
    text.lines()
        .filter_map(|l| {
            let f: Vec<&str> = l.split_whitespace().collect();
            match f.as_slice() {
                [id, "0", w, h] => Some((id.parse().ok()?, w.parse().ok()?, h.parse().ok()?)),
                _ => None,
            }
        })
        .max_by(|a: &(u64, f64, f64), b| (a.1 * a.2).total_cmp(&(b.1 * b.2)))
        .ok_or_else(|| format!("no on-screen window of pid {pid}: {text}"))
}

/// `screencapture -l <window>` (no shadow, no sound) to `out`.
fn shoot(window: u64, out: &PathBuf) -> Result<(), String> {
    let mut cmd = Command::new("/usr/sbin/screencapture");
    cmd.args(["-x", "-o", "-l", &window.to_string()]).arg(out);
    super::run_status(cmd, "screencapture")?;
    if out.is_file() {
        Ok(())
    } else {
        Err(format!("no picture at {}", out.display()))
    }
}

fn smoke_test(
    conn: &mut Conn,
    server: &Server,
    bench: &Path,
    pid: i32,
    label: &str,
) -> Result<Vec<String>, String> {
    let mut lines = Vec::new();
    let (_, w0, h0) = main_window(pid, bench)?;
    conn.call(
        "window.resizeForTest",
        json!({ "width": 900, "height": 600 }),
        Duration::ZERO,
    )?;
    std::thread::sleep(Duration::from_millis(1500));
    let (id, w1, h1) = main_window(pid, bench)?;
    let resized = bench.join(format!("smoke-{label}-resized.png"));
    shoot(id, &resized)?;
    lines.push(format!(
        "smoke: window {w0}x{h0} pt -> {w1}x{h1} pt after window.resizeForTest 900x600; picture {}",
        resized.display()
    ));

    let long = conn.open_tab(&server.url(&format!("{}?scroll=1", fixtures::LONG)))?;
    conn.wait_tab(long, LOAD)?;
    conn.select(long)?;
    // The page scrolls itself for 3 s once it runs on screen.
    std::thread::sleep(Duration::from_secs(4));
    let text = conn.call("page.text", json!({ "id": long }), Duration::from_secs(10))?;
    let scrolled = bench.join(format!("smoke-{label}-scrolled.png"));
    shoot(id, &scrolled)?;
    lines.push(format!(
        "smoke: long page {long} selected and scrolled by its own script ({} chars of text); \
         picture {}",
        text.as_str().map_or(0, str::len),
        scrolled.display()
    ));

    conn.call(
        "window.resizeForTest",
        json!({ "width": 1400, "height": 900 }),
        Duration::ZERO,
    )?;
    std::thread::sleep(Duration::from_secs(3));
    let (id2, w2, h2) = main_window(pid, bench)?;
    let big = bench.join(format!("smoke-{label}-large.png"));
    shoot(id2, &big)?;
    let mem = measure::memory(&System, pid)?;
    lines.push(format!(
        "smoke: window {w2}x{h2} pt after window.resizeForTest 1400x900: own {:.1} MB, IOSurface {}; \
         picture {}",
        measure::mb(mem.own_bytes),
        iosurface(pid).unwrap_or_default(),
        big.display()
    ));
    Ok(lines)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spreads_read_the_runs() {
        assert_eq!(spread(&[]), None);
        let s = spread(&[76.0, 91.0, 75.8, 76.1, 76.3, 75.9, 76.0, 91.1, 76.2, 75.7]).unwrap();
        assert_eq!(s.n, 10);
        assert!((s.min - 75.7).abs() < 1e-9);
        assert!((s.median - 76.05).abs() < 1e-9, "{s:?}");
        // Nearest rank: the 9th of 10.
        assert!((s.p90 - 91.0).abs() < 1e-9, "{s:?}");
        assert!((s.max - 91.1).abs() < 1e-9);
        let odd = spread(&[3.0, 1.0, 2.0]).unwrap();
        assert!((odd.median - 2.0).abs() < 1e-9);
        assert!((odd.p90 - 3.0).abs() < 1e-9);
    }
}
