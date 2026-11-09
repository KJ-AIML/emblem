//! `cargo xtask bench daily`: the P3a acceptance run (is Emblem ready for the owner's week of use),
//! nine checks through the script socket against a fresh test world (`bench-<pid>-1`, R9), a
//! report in `target/bench/daily.json`, exit 1 if one fails.
//!
//! The world is launched through LaunchServices from `target/bench/Emblem.app` (`--world`, always),
//! the fixture server (`fixtures`) serves every page on loopback, and the world is removed at the
//! end by `BenchWorld::remove` whether the checks passed or not. Checks 1 to 8 run in order against
//! one app, which is then quit and launched again on the same world (checks 6 and 7 need a
//! relaunch), and check 9 re-runs `demo-local` afterwards.
//!
//! The checks, and what makes each of them fail:
//! 1. **pop-ups.** A page with a `target=_blank` link is sent to `#go-N` and clicks its own link.
//!    Without a gesture: the pop-up is blocked and listed (`window.probe`'s `blocked`), no tab
//!    opens and the target is never requested. After `tab.gestureForTest`: a tab opens at the
//!    target, which is requested once. A page that calls `window.open` on load: blocked and listed,
//!    no tab, no request. *Fails* if a tab opens with no gesture, if none opens with one, or if an
//!    on-load window is not blocked and listed.
//! 2. **download.** In the world's own `<profile>/Downloads` (never `~/Downloads`). A page that
//!    starts a download by itself, with no click, asks first (a `download` dialog waits on its tab)
//!    and nothing is saved. After `tab.gestureForTest` the page's own click saves the file
//!    (`daily-report.txt`, the bytes the server sent); a second one saves `daily-report (2).txt`;
//!    both are listed `finished` by `window.probe`. *Fails* if the gestureless download is saved,
//!    if a file is missing, overwritten or has other bytes, if a name repeats, or if one is not
//!    listed.
//! 3. **dialog.** A background tab's `alert()` is held on the tab (`dialogs: ["alert"]`) while
//!    another tab is selected, the page's script waits (`/alive?dialog=after` is never requested),
//!    and once the tab is selected the alert is the selected tab's first dialog, which is what the
//!    window shows (`BrowserState::shown_dialog`). *Fails* if the alert is not held, the page runs
//!    on, or the selected tab does not show it.
//! 4. **find.** `page.find` of the fixture's word answers `{index: 1, total: 17}`, then `next`
//!    answers `{2, 17}`. *Fails* on any other number.
//! 5. **bookmark.** `bookmark.add` of the fixture article, then `field.suggest` offers it as a
//!    bookmark. *Fails* if the add is refused (it is: see "Hooks" below) or the line is missing.
//! 6. **history.** The user tab visits a fixture page and leaves it; `field.suggest` offers it from
//!    the history with its title; `history.clear {range: all}` takes it out, and it is still out
//!    after a relaunch (`field.suggest`, and the store read from disk). *Fails* if the visit is not
//!    offered, the clear is refused (it is: see "Hooks") or the page comes back.
//! 7. **settings.** `settings.set` of the search engine, the app quit and launched again on the same
//!    world; the store holds the new engine after the quit and again after the relaunch. *Fails* if
//!    the set is refused (it is: see "Hooks") or the store does not hold it.
//! 8. **icon.** A page on the fixture site that declares no icon has none (`icon: false`); the user
//!    tab then loads the article, which declares `/icon.png`, the app fetches it and the tab has an
//!    icon (`icon: true`). *Fails* if the control already has an icon, the icon is never requested,
//!    or the tab never gets one.
//! 9. **demo-local.** `demo-local` is re-run (its own world): checks 1, 3, 4, 5, 6 and 8 of it pass,
//!    and its numbers are within 5 % of the ones `log/devlog/2026-11-07-p2-demo.md` recorded
//!    (`P2`). Its checks 2 and 7 (cold start and footprint over budget) are the owner's decisions
//!    since P2 and are not judged here; the numbers are reported side by side. *Fails* if one of
//!    the six fails or a number regressed by more than 5 %.
//!
//! **Hooks.** A script has no `eval` command: the pages click for themselves (`#go-N`), after the
//! harness marked a gesture on them (`tab.gestureForTest`). A script has no path to
//! `bookmark.add`, `history.clear` or `settings.set` either: they are UI-only (Task 7, 6 and 8),
//! and `Surfaces::SCRIPT` is not widened here. The checks send them as the plan says and fail with
//! the engine's answer (`surface-denied`) until a test-world-only way to call them exists.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant};

use emblem_primitives::{Clock, Millis};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::demo_local::{self, Live, poll};
use super::fixtures::{self, Server};
use super::{BenchWorld, Conn, Options};

/// How long a page may take to load.
const LOAD: Duration = Duration::from_secs(20);
/// How long something that should happen at once may take.
const SOON: Duration = Duration::from_secs(8);
/// How long a download or an icon may take.
const SLOW: Duration = Duration::from_secs(15);
/// How long to wait before saying something did not happen.
const QUIET: Duration = Duration::from_millis(800);
/// The writer writes at most once a second: let what it holds reach the disk before a quit.
const WRITER: Duration = Duration::from_millis(2500);

/// What P2 recorded for the numbers check 9 compares (`log/devlog/2026-11-07-p2-demo.md`, "The demo
/// table": own footprint 75.9 MB and total 132.2 MB with 50 restored tabs, cold start 372 ms, idle
/// CPU 0.074 %).
pub const P2: [(&str, f64); 4] = [
    ("cold_start_ms", 372.0),
    ("own_mb", 75.9),
    ("total_mb", 132.2),
    ("idle_cpu_percent", 0.074),
];
/// How much worse than P2 a number may be, in percent.
pub const REGRESSION_LIMIT_PERCENT: f64 = 5.0;
/// The checks of `demo-local` that must still pass; its 2 and 7 are over budget since P2.
pub const DEMO_LOCAL_CHECKS: [u8; 6] = [1, 3, 4, 5, 6, 8];

/// The nine checks' names, by id.
pub const CHECKS: [(u8, &str); 9] = [
    (
        1,
        "pop-ups: a gestured target=_blank link opens a tab, an on-load window.open is blocked and listed",
    ),
    (
        2,
        "download: lands in the world's downloads dir under a unique name and is listed",
    ),
    (
        3,
        "dialog: a background alert() is held, then shown when its tab is selected",
    ),
    (4, "find: 1 of 17, then 2 of 17"),
    (
        5,
        "bookmark: a bookmark of a fixture page appears in field.suggest",
    ),
    (
        6,
        "history: the visited fixture is found; history.clear all empties it, after a relaunch too",
    ),
    (
        7,
        "settings: settings.set of the search engine persists across a relaunch",
    ),
    (8, "icon: the tab row has an icon for the fixture site"),
    (
        9,
        "demo-local: its 6 checks pass again, P2's numbers within 5 %",
    ),
];

/// One check's result.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Check {
    pub id: u8,
    pub name: String,
    pub ok: bool,
    pub detail: String,
}

/// One `page.find` answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FindAnswer {
    pub index: u64,
    pub total: u64,
}

/// What the store held on disk, read after the app quit (it holds the file's lock while it runs).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Disk {
    /// `"after the first quit"`, `"after the relaunch"`.
    pub when: String,
    pub search_engine: String,
    pub history_pages: Vec<String>,
    pub bookmarks: Vec<String>,
}

/// One number of `demo-local` against P2's.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Compared {
    pub name: String,
    pub p2: f64,
    /// `None` when this run did not read it.
    pub now: Option<f64>,
    pub change_percent: Option<f64>,
    /// The most it may be: P2's number plus `REGRESSION_LIMIT_PERCENT`.
    pub limit: f64,
    pub ok: bool,
}

/// Every number the run read. Empty where the step did not get that far.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Numbers {
    pub fixture_port: Option<u16>,
    /// Where the world's downloads went.
    pub downloads_dir: Option<String>,
    /// Check 1: the tab the gestured click opened, and the pop-ups listed as blocked after the
    /// click with no gesture and after the on-load `window.open`.
    pub popup_tab: Option<u64>,
    pub blocked_without_gesture: Option<usize>,
    pub blocked_on_load: Option<usize>,
    /// Check 2: the download names `window.probe` listed (oldest first) and the files in the
    /// downloads dir.
    pub downloads: Vec<String>,
    pub downloaded_files: Vec<String>,
    /// Check 4.
    pub find: Vec<FindAnswer>,
    /// Check 8: how many times the app asked for `/icon.png`.
    pub icon_requests: Option<usize>,
    /// What the store held after the first quit and after the relaunch.
    pub disk: Vec<Disk>,
    /// Check 9: `demo-local`'s numbers against P2's.
    pub demo_local: Vec<Compared>,
}

/// `target/bench/daily.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Report {
    pub command: String,
    pub world: String,
    /// The plan's nine, by id.
    pub checks: Vec<Check>,
    pub numbers: Numbers,
    pub pass: bool,
    /// What stopped the run early, if anything.
    pub error: Option<String>,
    pub notes: Vec<String>,
}

impl Report {
    pub fn new(world: &str) -> Report {
        Report {
            command: "daily".to_owned(),
            world: world.to_owned(),
            checks: Vec::new(),
            numbers: Numbers::default(),
            pass: false,
            error: None,
            notes: Vec::new(),
        }
    }

    /// Records check `id`.
    pub fn check(&mut self, id: u8, ok: bool, detail: impl Into<String>) {
        let name = CHECKS
            .iter()
            .find(|(i, _)| *i == id)
            .map_or("?", |(_, n)| *n);
        self.checks.retain(|c| c.id != id);
        self.checks.push(Check {
            id,
            name: name.to_owned(),
            ok,
            detail: detail.into(),
        });
    }

    /// Fills in every check that did not run as failed, sorts them, and sets `pass`: true only
    /// when all nine passed and nothing stopped the run.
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
            && self.checks.len() == CHECKS.len()
            && self.checks.iter().all(|c| c.ok);
    }
}

// ---- reading what the app answers -------------------------------------------------------------

/// Tab `id` in a `window.probe` answer.
fn tab_value(probe: &Value, id: u64) -> Option<&Value> {
    super::probe_tabs(probe)
        .iter()
        .find(|t| t.get("id").and_then(Value::as_u64) == Some(id))
}

/// Every tab id in a probe.
fn tab_ids(probe: &Value) -> BTreeSet<u64> {
    super::probe_tabs(probe)
        .iter()
        .filter_map(|t| t.get("id").and_then(Value::as_u64))
        .collect()
}

/// How many blocked pop-ups tab `id` lists.
fn blocked_of(probe: &Value, id: u64) -> usize {
    tab_value(probe, id)
        .and_then(|t| t.get("blocked"))
        .and_then(Value::as_u64)
        .and_then(|n| usize::try_from(n).ok())
        .unwrap_or(0)
}

/// The kinds of the dialogs waiting on tab `id`, oldest first.
fn dialogs_of(probe: &Value, id: u64) -> Vec<String> {
    tab_value(probe, id)
        .and_then(|t| t.get("dialogs"))
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|k| k.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

/// Does the tab row of tab `id` have an icon?
fn icon_of(probe: &Value, id: u64) -> bool {
    tab_value(probe, id)
        .and_then(|t| t.get("icon"))
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

/// The page tab `id` shows.
fn url_of(probe: &Value, id: u64) -> Option<String> {
    tab_value(probe, id)
        .and_then(|t| t.get("url"))
        .and_then(Value::as_str)
        .map(str::to_owned)
}

/// The tab that was selected.
fn selected_of(probe: &Value) -> Option<u64> {
    probe.get("selected").and_then(Value::as_u64)
}

/// The downloads of a probe, oldest first, as `(name, state)`.
fn downloads_of(probe: &Value) -> Vec<(String, String)> {
    let mut list: Vec<(String, String)> = probe
        .get("downloads")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|d| {
                    let name = d.get("name").and_then(Value::as_str)?;
                    let state = d.get("state").and_then(Value::as_str)?;
                    Some((name.to_owned(), state.to_owned()))
                })
                .collect()
        })
        .unwrap_or_default();
    // `window.probe` lists the newest first.
    list.reverse();
    list
}

/// The id of a tab that is not in `before` and shows a page whose address holds `part`.
fn new_tab_with(probe: &Value, before: &BTreeSet<u64>, part: &str) -> Option<u64> {
    super::probe_tabs(probe).iter().find_map(|t| {
        let id = t.get("id").and_then(Value::as_u64)?;
        let url = t.get("url").and_then(Value::as_str)?;
        (!before.contains(&id) && url.contains(part)).then_some(id)
    })
}

/// The lines of a `field.suggest` answer of `kind` (`url`, `bookmark`, `openTab`, `search`) whose
/// address holds `part`.
fn suggest_lines<'a>(answer: &'a Value, kind: &str, part: &str) -> Vec<&'a Value> {
    answer
        .as_array()
        .map(|lines| {
            lines
                .iter()
                .filter(|l| {
                    l.get("type").and_then(Value::as_str) == Some(kind)
                        && l.get("url")
                            .and_then(Value::as_str)
                            .is_some_and(|u| u.contains(part))
                })
                .collect()
        })
        .unwrap_or_default()
}

/// The names of the files directly in `dir`, sorted.
fn dir_names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .map(|entries| {
            entries
                .filter_map(|e| e.ok())
                .filter_map(|e| e.file_name().to_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    names
}

/// How a refused hook reads in a check's detail: the command, and what the engine said.
fn refused(cmd: &str, error: &str) -> String {
    if error.contains("surface-denied") {
        format!(
            "{cmd} is refused to a script ({error}): it is UI-only, and no test-world-only path to \
             it exists, so this check cannot run as the plan states it"
        )
    } else {
        format!("{cmd} failed: {error}")
    }
}

/// Check 4's judgement: `page.find` answered `{1, 17}` and then `{2, 17}`.
pub fn judge_find(first: &Value, second: &Value) -> (bool, String) {
    let read = |v: &Value| -> Option<(u64, u64, bool)> {
        Some((
            v.get("index")?.as_u64()?,
            v.get("total")?.as_u64()?,
            v.get("capped")?.as_bool()?,
        ))
    };
    let want = u64::try_from(fixtures::FIND_MATCHES).unwrap_or(u64::MAX);
    let ok = read(first) == Some((1, want, false)) && read(second) == Some((2, want, false));
    (
        ok,
        format!(
            "`{}` in {}: start {first}, next {second} (want index 1 then 2 of {want}, not capped)",
            fixtures::FIND_QUERY,
            fixtures::FIND
        ),
    )
}

/// `x` over `p2` as a percent change, and whether it stays within the limit.
fn compare(name: &str, p2: f64, now: Option<f64>) -> Compared {
    let limit = p2 * (1.0 + REGRESSION_LIMIT_PERCENT / 100.0);
    let change_percent = now.map(|n| (n - p2) / p2 * 100.0);
    Compared {
        name: name.to_owned(),
        p2,
        now,
        change_percent: change_percent.map(round2),
        limit: round3(limit),
        ok: now.is_some_and(|n| n <= limit),
    }
}

fn round2(x: f64) -> f64 {
    (x * 100.0).round() / 100.0
}

fn round3(x: f64) -> f64 {
    (x * 1000.0).round() / 1000.0
}

/// Check 9's judgement of a `demo-local` run: no early stop, its prechecks and the six checks of
/// `DEMO_LOCAL_CHECKS` passed, and none of P2's numbers is more than 5 % worse. Answers the
/// verdict, the account, and the numbers side by side.
pub fn judge_demo_local(r: &demo_local::Report) -> (bool, String, Vec<Compared>) {
    let read = |name: &str| -> Option<f64> {
        let ms = |v: Option<u64>| v.and_then(|v| u32::try_from(v).ok()).map(f64::from);
        match name {
            "cold_start_ms" => ms(r.numbers.cold_start_ms),
            "own_mb" => r.numbers.own_mb,
            "total_mb" => r.numbers.total_mb,
            "idle_cpu_percent" => r.numbers.idle_cpu_percent,
            _ => None,
        }
    };
    let compared: Vec<Compared> = P2
        .iter()
        .map(|(name, p2)| compare(name, *p2, read(name)))
        .collect();
    let mut problems: Vec<String> = Vec::new();
    if let Some(e) = &r.error {
        problems.push(format!("demo-local stopped: {e}"));
    }
    for c in r.prechecks.iter().filter(|c| !c.pass) {
        problems.push(format!("precheck failed: {}", c.name));
    }
    let mut results = Vec::new();
    for id in DEMO_LOCAL_CHECKS {
        let found = r.checks.iter().find(|c| c.id == id);
        let pass = found.is_some_and(|c| c.pass);
        results.push(format!("{id}: {}", if pass { "pass" } else { "FAIL" }));
        if !pass {
            problems.push(format!("demo-local check {id} did not pass"));
        }
    }
    let mut numbers = Vec::new();
    for c in &compared {
        let now = c.now.map_or("not read".to_owned(), |n| format!("{n}"));
        let change = c
            .change_percent
            .map_or(String::new(), |p| format!(", {p:+.1} %"));
        numbers.push(format!(
            "{} {now} vs P2 {} (limit {}{change})",
            c.name, c.p2, c.limit
        ));
        if !c.ok {
            problems.push(format!(
                "{} regressed past {REGRESSION_LIMIT_PERCENT} %",
                c.name
            ));
        }
    }
    let others: Vec<String> = [2_u8, 7]
        .iter()
        .map(|id| {
            let pass = r.checks.iter().any(|c| c.id == *id && c.pass);
            format!(
                "{id}: {}",
                if pass {
                    "pass"
                } else {
                    "over budget (owner's call)"
                }
            )
        })
        .collect();
    let detail = format!(
        "demo-local checks {}; its others {}; numbers: {}{}",
        results.join(", "),
        others.join(", "),
        numbers.join("; "),
        if problems.is_empty() {
            String::new()
        } else {
            format!(" -- PROBLEMS: {}", problems.join("; "))
        }
    );
    (problems.is_empty(), detail, compared)
}

// ---- the store, read from disk ------------------------------------------------------------------

/// The wall clock, for the store's load functions.
struct WallClock;

impl Clock for WallClock {
    fn now(&self) -> Millis {
        let ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
            .unwrap_or_default();
        Millis(ms)
    }
}

/// What the world's store holds now. The app must not be running: it holds the file's lock.
fn read_disk(world: &BenchWorld, when: &str) -> Result<Disk, String> {
    let store = emblem_store::Store::open(&world.profile).map_err(|e| format!("store: {e}"))?;
    let settings = store
        .load_settings(&WallClock)
        .map_err(|e| format!("settings: {e}"))?;
    let history = store
        .load_history(&WallClock)
        .map_err(|e| format!("history: {e}"))?;
    let bookmarks = store
        .load_bookmarks(&WallClock)
        .map_err(|e| format!("bookmarks: {e}"))?;
    let engine = serde_json::to_value(&settings)
        .ok()
        .and_then(|v| {
            v.get("search_engine")
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .unwrap_or_else(|| "?".to_owned());
    Ok(Disk {
        when: when.to_owned(),
        search_engine: engine,
        history_pages: history.entries.keys().cloned().collect(),
        bookmarks: bookmarks
            .links()
            .map(|(_, _, url)| url.as_str().to_owned())
            .collect(),
    })
}

// ---- the world ----------------------------------------------------------------------------------

/// A running app: the connection, the probe it first answered, its pid.
struct Launched {
    conn: Conn,
    probe: Value,
    pid: i32,
}

/// Launches `app` on `world` (the same world again for a relaunch), and waits until it answers.
fn launch(app: &Path, world: &BenchWorld, log: &Path) -> Result<Launched, String> {
    let started = super::launch_app(app, world, &[], log)?;
    let (_timings, conn, probe) = super::first_probe(world, started, Duration::from_secs(60))?;
    let pid = super::wait_pid(world, Duration::from_secs(5))?;
    Ok(Launched { conn, probe, pid })
}

/// What the harness drives: the connection to the app, the fixture server and the world.
struct Env<'a> {
    conn: Conn,
    server: &'a Server,
    world: &'a BenchWorld,
    /// The tab the window opened: a user tab (the history and the bookmarks are kept for those
    /// only, not for the bench tabs `tab.new` makes), selected.
    user: u64,
    numbers: Numbers,
}

impl Env<'_> {
    fn call(&mut self, cmd: &str, params: Value) -> Result<Value, String> {
        self.conn.call(cmd, params, Duration::ZERO)
    }

    fn probe(&mut self) -> Result<Value, String> {
        self.conn.probe()
    }

    /// Probes every 100 ms until `f` says yes (the probe is answered) or `within` has passed
    /// (`None`).
    fn until(
        &mut self,
        within: Duration,
        mut f: impl FnMut(&Value) -> bool,
    ) -> Result<Option<Value>, String> {
        let deadline = Instant::now() + within;
        loop {
            let probe = self.conn.probe()?;
            if f(&probe) {
                return Ok(Some(probe));
            }
            if Instant::now() >= deadline {
                return Ok(None);
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    /// A bench tab at `path` (in the background), once it has loaded.
    fn open_loaded(&mut self, path: &str) -> Result<u64, String> {
        let id = self.conn.open_tab(&self.server.url(path))?;
        self.conn.wait_tab(id, LOAD)?;
        Ok(id)
    }

    fn close(&mut self, id: u64) -> Result<(), String> {
        self.call("tab.close", json!({ "id": id })).map(|_| ())
    }

    /// `http://<host>:<port><path>`: the fixture server under another name. A site is its scheme,
    /// host and port (`IconKey`), and `*.localhost` is the machine itself, so another name is
    /// another site (as `demo-local`'s `ok.localhost` and `ads.localhost`).
    fn url_on(&self, host: &str, path: &str) -> String {
        format!("http://{host}:{}{path}", self.server.port())
    }

    /// Tab `id` goes to `path` and is waited for until the server was asked for it and the page
    /// loaded.
    fn visit(&mut self, id: u64, path: &str) -> Result<(), String> {
        let url = self.server.url(path);
        self.visit_url(id, &url, path)
    }

    /// As `visit`, for any `url` whose request the server logs as `path`.
    fn visit_url(&mut self, id: u64, url: &str, path: &str) -> Result<(), String> {
        let seen = self.server.count(path);
        self.call("tab.navigate", json!({ "id": id, "url": url }))?;
        let asked = poll(LOAD, || self.server.count(path) > seen);
        if !asked {
            return Err(format!("{path}: the server was never asked for it"));
        }
        self.conn.wait_tab(id, LOAD)?;
        Ok(())
    }

    /// Makes the page of tab `id` (at `page`, with its query) click its own link, the `n`th time:
    /// the harness has no click to send, so the page is sent to `#go-<n>`, a change of its
    /// fragment that it answers by clicking. With `gesture`, the web engine's ledger is marked
    /// first (`tab.gestureForTest`), as if the person had clicked on the page just now.
    fn click_page(&mut self, id: u64, page: &str, n: u32, gesture: bool) -> Result<(), String> {
        if gesture {
            self.call("tab.gestureForTest", json!({ "id": id }))?;
        }
        let url = format!("{}#go-{n}", self.server.url(page));
        self.call("tab.navigate", json!({ "id": id, "url": url }))
            .map(|_| ())
    }

    /// Check 1.
    fn popups_check(&mut self) -> Result<(bool, String), String> {
        let page = format!("{}?mode=click", fixtures::POPUP);
        let tab = self.open_loaded(&page)?;
        let before = tab_ids(&self.probe()?);

        // A click with no gesture behind it: the pop-up is blocked and listed.
        self.click_page(tab, &page, 1, false)?;
        let listed = self.until(SOON, |p| blocked_of(p, tab) >= 1)?.is_some();
        std::thread::sleep(QUIET);
        let probe = self.probe()?;
        let blocked = blocked_of(&probe, tab);
        let opened_without = new_tab_with(&probe, &before, "popup=link").is_some();
        let asked_without = self.server.count("popup=link");
        self.numbers.blocked_without_gesture = Some(blocked);

        // The same click right after a gesture: a tab opens at the link's target.
        self.click_page(tab, &page, 2, true)?;
        let opened = self.until(SOON, |p| new_tab_with(p, &before, "popup=link").is_some())?;
        let popup_tab = opened
            .as_ref()
            .and_then(|p| new_tab_with(p, &before, "popup=link"));
        self.numbers.popup_tab = popup_tab;
        if let Some(id) = popup_tab {
            self.conn.wait_tab(id, LOAD)?;
        }
        std::thread::sleep(QUIET);
        let asked_with = self.server.count("popup=link");

        // A page that opens a window as soon as it has loaded: blocked and listed, no tab.
        let ids = tab_ids(&self.probe()?);
        let onload = self.open_loaded(&format!("{}?mode=onload", fixtures::POPUP))?;
        let on_load_listed = self.until(SOON, |p| blocked_of(p, onload) >= 1)?.is_some();
        std::thread::sleep(QUIET);
        let probe = self.probe()?;
        let on_load_blocked = blocked_of(&probe, onload);
        let on_load_opened = new_tab_with(&probe, &ids, "popup=onload").is_some();
        let on_load_asked = self.server.count("popup=onload");
        self.numbers.blocked_on_load = Some(on_load_blocked);

        let ok = listed
            && blocked == 1
            && !opened_without
            && asked_without == 0
            && popup_tab.is_some()
            && asked_with == 1
            && on_load_listed
            && on_load_blocked >= 1
            && !on_load_opened
            && on_load_asked == 0;
        for id in [Some(tab), popup_tab, Some(onload)].into_iter().flatten() {
            self.close(id)?;
        }
        Ok((
            ok,
            format!(
                "click with no gesture: listed as blocked {blocked} (want 1), tab opened \
                 {opened_without}, target requested {asked_without}x; click after \
                 tab.gestureForTest: tab {popup_tab:?} opened, target requested {asked_with}x (want \
                 1); window.open on load: listed {on_load_blocked}, tab opened {on_load_opened}, \
                 target requested {on_load_asked}x"
            ),
        ))
    }

    /// Check 2.
    fn download_check(&mut self) -> Result<(bool, String), String> {
        let dir = self.world.profile.join("Downloads");
        self.numbers.downloads_dir = Some(dir.display().to_string());

        // A page that starts a download by itself asks first and saves nothing.
        let auto = self.open_loaded(&format!("{}?auto=1", fixtures::DOWNLOAD_PAGE))?;
        let asked = self
            .until(SOON, |p| {
                dialogs_of(p, auto).iter().any(|k| k == "download")
            })?
            .is_some();
        std::thread::sleep(QUIET);
        let held = self.probe()?;
        let listed_while_held = downloads_of(&held).len();
        let files_while_held = dir_names(&dir);
        self.close(auto)?;

        // Clicks after a gesture: saved, listed, and the second under a name of its own.
        let page = self.open_loaded(fixtures::DOWNLOAD_PAGE)?;
        self.click_page(page, fixtures::DOWNLOAD_PAGE, 1, true)?;
        let first = self.until(SLOW, |p| {
            downloads_of(p)
                .iter()
                .filter(|(_, s)| s == "finished")
                .count()
                >= 1
        })?;
        self.click_page(page, fixtures::DOWNLOAD_PAGE, 2, true)?;
        let second = self.until(SLOW, |p| {
            downloads_of(p)
                .iter()
                .filter(|(_, s)| s == "finished")
                .count()
                >= 2
        })?;
        self.close(page)?;
        let listed = self.probe()?;
        let finished: Vec<String> = downloads_of(&listed)
            .into_iter()
            .filter(|(_, s)| s == "finished")
            .map(|(n, _)| n)
            .collect();
        let files = dir_names(&dir);
        self.numbers.downloads.clone_from(&finished);
        self.numbers.downloaded_files.clone_from(&files);
        let bytes_ok = !finished.is_empty()
            && finished.iter().all(|n| {
                std::fs::read(dir.join(n)).is_ok_and(|b| b == fixtures::DOWNLOAD_BODY.as_bytes())
            });
        let distinct = finished.iter().collect::<BTreeSet<_>>().len() == finished.len();
        let stem = fixtures::DOWNLOAD_NAME;
        let named = finished.first().map(String::as_str) == Some(stem)
            && finished.get(1).map(String::as_str) == Some("daily-report (2).txt");
        let ok = asked
            && listed_while_held == 0
            && files_while_held.is_empty()
            && first.is_some()
            && second.is_some()
            && finished.len() == 2
            && distinct
            && named
            && bytes_ok
            && files == {
                let mut f = finished.clone();
                f.sort();
                f
            };
        Ok((
            ok,
            format!(
                "dir {}: a download the page started with no click: dialog raised {asked}, \
                 {listed_while_held} listed and files {files_while_held:?} meanwhile (want none); \
                 two clicks after tab.gestureForTest: listed finished {finished:?} (want \
                 [{stem:?}, \"daily-report (2).txt\"]), files {files:?}, every file has the \
                 server's bytes: {bytes_ok}",
                dir.display()
            ),
        ))
    }

    /// Check 3.
    fn dialog_check(&mut self) -> Result<(bool, String), String> {
        self.conn.select(self.user)?;
        let tab = self.open_loaded(fixtures::DIALOG)?;
        let held = self
            .until(SOON, |p| dialogs_of(p, tab) == ["alert"])?
            .is_some();
        std::thread::sleep(QUIET);
        let background = self.probe()?;
        let user_shows = dialogs_of(&background, self.user);
        let selected_before = selected_of(&background);
        let before = self.server.count("dialog=before");
        let after_held = self.server.count("dialog=after");

        self.conn.select(tab)?;
        let shown = self.probe()?;
        let selected_now = selected_of(&shown);
        let dialogs_now = dialogs_of(&shown, tab);
        std::thread::sleep(QUIET);
        let after_shown = self.server.count("dialog=after");

        // The window is the user tab's again, and the page goes (its alert is cancelled).
        self.conn.select(self.user)?;
        self.close(tab)?;
        let ok = held
            && selected_before == Some(self.user)
            && dialogs_of(&background, tab) == ["alert"]
            && user_shows.is_empty()
            && before == 1
            && after_held == 0
            && selected_now == Some(tab)
            && dialogs_now == ["alert"]
            && after_shown == 0;
        Ok((
            ok,
            format!(
                "tab {tab} in the background (tab {} selected: {selected_before:?}): alert held \
                 {held}, dialogs {:?} on it and {user_shows:?} on the selected tab; the page's \
                 script reached the alert ({before} request) and went no further ({after_held} \
                 after); tab selected: selected {selected_now:?}, its first dialog {dialogs_now:?}, \
                 page still waiting ({after_shown} after)",
                self.user,
                dialogs_of(&background, tab)
            ),
        ))
    }

    /// Check 4.
    fn find_check(&mut self) -> Result<(bool, String), String> {
        let tab = self.open_loaded(fixtures::FIND)?;
        let params = |step: &str| json!({ "id": tab, "query": fixtures::FIND_QUERY, "step": step });
        let first = self
            .conn
            .call("page.find", params("start"), Duration::from_secs(5))?;
        let second = self
            .conn
            .call("page.find", params("next"), Duration::from_secs(5))?;
        self.numbers.find = [&first, &second]
            .iter()
            .filter_map(|v| {
                Some(FindAnswer {
                    index: v.get("index")?.as_u64()?,
                    total: v.get("total")?.as_u64()?,
                })
            })
            .collect();
        self.call("page.findEnd", json!({ "id": tab }))?;
        self.close(tab)?;
        Ok(judge_find(&first, &second))
    }

    /// Check 8. The app asks once for a site's icon (a site is its scheme, host and port): a site
    /// whose first fetch gave nothing, such as the `/favicon.ico` of a page that declares no icon
    /// (a 404 here), is not asked again this run (`net::NetBridge`). So the control and the page
    /// that declares the icon are on two names of the server, two sites.
    fn icon_check(&mut self) -> Result<(bool, String), String> {
        // The control: a page that declares no icon has none.
        let bare = self.url_on("control.localhost", fixtures::PAGE_A);
        let control = self.conn.open_tab(&bare)?;
        self.conn.wait_tab(control, LOAD)?;
        std::thread::sleep(Duration::from_millis(1500));
        let control_icon = icon_of(&self.probe()?, control);
        let favicon_asked = self.server.saw_path("/favicon.ico");
        // The subject: an article that declares `/icon.png`, shown in the user tab.
        let user = self.user;
        let article = self.url_on("icon.localhost", fixtures::ARTICLE);
        self.visit_url(user, &article, fixtures::ARTICLE)?;
        let got = self.until(SLOW, |p| icon_of(p, user))?.is_some();
        let requests = self.server.count(fixtures::ICON);
        self.numbers.icon_requests = Some(requests);
        self.close(control)?;
        Ok((
            got && !control_icon && requests >= 1,
            format!(
                "control.localhost, a page that declares no icon (the app asked for /favicon.ico: \
                 {favicon_asked}): icon {control_icon}; icon.localhost, the article {} that \
                 declares {}: the app asked for it {requests}x, user tab {user} has an icon: {got}",
                fixtures::ARTICLE,
                fixtures::ICON
            ),
        ))
    }

    /// Check 5.
    fn bookmark_check(&mut self) -> Result<(bool, String), String> {
        let user = self.user;
        let showing = url_of(&self.probe()?, user).is_some_and(|u| u.contains(fixtures::ARTICLE));
        if !showing {
            self.visit(user, fixtures::ARTICLE)?;
        }
        let added = self.call("bookmark.add", json!({ "tab": user }));
        if let Err(e) = added {
            return Ok((false, refused("bookmark.add", &e)));
        }
        // A page that is open is not offered a second time as a bookmark: leave it.
        self.visit(user, fixtures::PAGE_B)?;
        let answer = self.call("field.suggest", json!({ "text": "article.html" }))?;
        let lines = suggest_lines(&answer, "bookmark", fixtures::ARTICLE);
        let titled = lines
            .iter()
            .any(|l| l.get("title").and_then(Value::as_str) == Some("Daily Article Fixture"));
        Ok((
            lines.len() == 1 && titled,
            format!(
                "bookmark.add of tab {user} on the article, then field.suggest(\"article.html\"): \
                 {} bookmark line(s) for it (want 1, titled \"Daily Article Fixture\"): {answer}",
                lines.len()
            ),
        ))
    }
}

/// What the first half of check 6 saw, and what is left for after the relaunch.
struct HistoryRun {
    /// The `field.suggest` history line for the visited page, as the app answered it.
    offered: Option<Value>,
    /// The suggest answer, for the detail.
    answer: Value,
    /// `history.clear`'s answer, or why it failed.
    cleared: Result<Value, String>,
    /// History lines for the page right after the clear.
    after_clear: Option<usize>,
}

impl Env<'_> {
    /// The first half of check 6: the user tab visits the form page and leaves it, so the page is
    /// not an open tab but only in the history; `field.suggest` offers it; then `history.clear`.
    fn history_before(&mut self) -> Result<HistoryRun, String> {
        let user = self.user;
        self.visit(user, fixtures::FORM)?;
        // The page's title reaches the history a moment after its address.
        std::thread::sleep(Duration::from_millis(600));
        self.visit(user, fixtures::PAGE_B)?;
        let answer = self.call("field.suggest", json!({ "text": "form.html" }))?;
        let offered = suggest_lines(&answer, "url", fixtures::FORM)
            .first()
            .map(|l| (*l).clone());
        let cleared = self.call("history.clear", json!({ "range": "all" }));
        let after_clear = if cleared.is_ok() {
            let now = self.call("field.suggest", json!({ "text": "form.html" }))?;
            Some(suggest_lines(&now, "url", fixtures::FORM).len())
        } else {
            None
        };
        Ok(HistoryRun {
            offered,
            answer,
            cleared,
            after_clear,
        })
    }
}

/// Check 6's verdict once the app has been relaunched. `after_reload` is how many history lines
/// `field.suggest` offers for the page then (`None`: the relaunch did not happen), `disk` what the
/// store held after the relaunch.
fn judge_history(
    run: &HistoryRun,
    after_reload: Option<usize>,
    disk: Option<&Disk>,
) -> (bool, String) {
    let titled = run
        .offered
        .as_ref()
        .and_then(|l| l.get("title"))
        .and_then(Value::as_str)
        == Some("Fixture form");
    let visited = format!(
        "visited {}: field.suggest(\"form.html\") offered it from the history {} (title \"Fixture form\": {titled}): {}",
        fixtures::FORM,
        run.offered.is_some(),
        run.answer
    );
    match &run.cleared {
        Err(e) => (false, format!("{visited}; {}", refused("history.clear", e))),
        Ok(cleared) => {
            let on_disk = disk.map(|d| d.history_pages.iter().any(|p| p.contains(fixtures::FORM)));
            let ok = run.offered.is_some()
                && titled
                && run.after_clear == Some(0)
                && after_reload == Some(0)
                && on_disk == Some(false);
            (
                ok,
                format!(
                    "{visited}; history.clear all answered {cleared}; offered after it: {:?}, \
                     after the relaunch: {after_reload:?}, in the store after the relaunch: {on_disk:?}",
                    run.after_clear
                ),
            )
        }
    }
}

/// Check 7's verdict: the set was accepted, and the store holds the engine after the first quit and
/// again after the relaunch.
fn judge_settings(set: &Result<Value, String>, disks: &[Disk], want: &str) -> (bool, String) {
    let held: Vec<String> = disks
        .iter()
        .map(|d| format!("{}: {}", d.when, d.search_engine))
        .collect();
    match set {
        Err(e) => (
            false,
            format!(
                "{}; the store held ({}) -- the default is untouched",
                refused("settings.set", e),
                held.join(", ")
            ),
        ),
        Ok(_) => (
            disks.len() == 2 && disks.iter().all(|d| d.search_engine == want),
            format!(
                "settings.set search_engine={want}; the store held ({}), want `{want}` both times",
                held.join(", ")
            ),
        ),
    }
}

/// The key and value check 7 sets: a picker's value that is not the default.
const SETTING: (&str, &str) = ("search_engine", "kagi");

/// Quits the app (after the writer's debounce) and reads the store. The file's lock goes a moment
/// after the process does (a read straight after the exit is refused as `already open`), so a
/// refused read is tried again for a few seconds; any other failure is the answer.
fn quit_and_read(live: &mut Live, world: &BenchWorld, when: &str) -> Result<Disk, String> {
    std::thread::sleep(WRITER);
    if let Some(pid) = live.pid.take() {
        super::stop(pid, Duration::from_secs(10));
    }
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match read_disk(world, when) {
            Err(e) if e.contains("already open") && Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(250));
            }
            other => return other,
        }
    }
}

/// Launches, checks 1 to 8, quits, relaunches, finishes 6 and 7, quits. The world is removed when
/// `live` goes (whatever happened).
fn daily_world(
    opts: &Options,
    app: &Path,
    bench: &Path,
    report: &mut Report,
) -> Result<(), String> {
    let home = super::home()?;
    let name = format!("bench-{}-1", std::process::id());
    let world = BenchWorld::fresh_named(&home, &name)?;
    report.world.clone_from(&world.name);
    let mut live = Live {
        world: world.clone(),
        keep_world: opts.keep_world,
        pid: None,
    };
    let server = Server::start().map_err(|e| format!("fixture server: {e}"))?;
    report.numbers.fixture_port = Some(server.port());
    report
        .notes
        .push(format!("fixture server on 127.0.0.1:{}", server.port()));

    let log = bench.join("daily-emblem.log");
    let first = launch(app, &world, &log)?;
    live.pid = Some(first.pid);
    report.notes.push(format!("app stderr: {}", log.display()));
    let user = selected_of(&first.probe)
        .ok_or_else(|| format!("the window opened with no selected tab: {}", first.probe))?;
    let mut env = Env {
        conn: first.conn,
        server: &server,
        world: &world,
        user,
        numbers: Numbers::default(),
    };

    // 8 first: its control needs the fixture site to have no icon yet.
    record(report, 8, env.icon_check());
    record(report, 1, env.popups_check());
    record(report, 2, env.download_check());
    record(report, 3, env.dialog_check());
    record(report, 4, env.find_check());
    let bookmark = env.bookmark_check();
    record(report, 5, bookmark);
    let history = env.history_before();
    let setting = env.call(
        "settings.set",
        json!({ "key": SETTING.0, "value": SETTING.1 }),
    );

    // The relaunch: quit, read the disk, start the same world again.
    let mut disks = Vec::new();
    let mut after_reload = None;
    let mut relaunch_error = None;
    match quit_and_read(&mut live, &world, "after the first quit") {
        Ok(d) => disks.push(d),
        Err(e) => relaunch_error = Some(e),
    }
    if relaunch_error.is_none() {
        let log2 = bench.join("daily-emblem-2.log");
        match launch(app, &world, &log2) {
            Ok(second) => {
                live.pid = Some(second.pid);
                env.conn = second.conn;
                match env.call("field.suggest", json!({ "text": "form.html" })) {
                    Ok(now) => {
                        after_reload = Some(suggest_lines(&now, "url", fixtures::FORM).len());
                    }
                    Err(e) => relaunch_error = Some(e),
                }
                match quit_and_read(&mut live, &world, "after the relaunch") {
                    Ok(d) => disks.push(d),
                    Err(e) => relaunch_error = Some(e),
                }
            }
            Err(e) => relaunch_error = Some(e),
        }
    }
    env.numbers.disk.clone_from(&disks);

    match &history {
        Ok(run) => {
            let (ok, detail) = judge_history(run, after_reload, disks.get(1));
            let detail = relaunch_error
                .as_ref()
                .map_or(detail.clone(), |e| format!("{detail}; relaunch: {e}"));
            report.check(6, ok && relaunch_error.is_none(), detail);
        }
        Err(e) => report.check(6, false, format!("error: {e}")),
    }
    let (ok, detail) = judge_settings(&setting, &disks, SETTING.1);
    let detail = relaunch_error
        .as_ref()
        .map_or(detail.clone(), |e| format!("{detail}; relaunch: {e}"));
    report.check(7, ok && relaunch_error.is_none(), detail);
    report.notes.push(
        "check 7 reads the engine from the store after the quit and again after the relaunch: a \
         script cannot see a setting, and a search through `field.submit` would make the page load \
         the engine's real site"
            .to_owned(),
    );
    report.numbers = Numbers {
        fixture_port: report.numbers.fixture_port,
        ..env.numbers
    };
    drop(live);
    drop(server);
    Ok(())
}

/// Records a check that returned `Ok((ok, detail))`, or failed to run (`Err`).
fn record(report: &mut Report, id: u8, result: Result<(bool, String), String>) {
    match result {
        Ok((ok, detail)) => report.check(id, ok, detail),
        Err(e) => report.check(id, false, format!("error: {e}")),
    }
}

/// Check 9: `demo-local`, in its own world, after this one is gone.
fn demo_local_check(root: &Path, opts: &Options, report: &mut Report) {
    let mut options = opts.clone();
    // The release build and the bundle are this run's already.
    options.no_build = true;
    let run = demo_local::run_and_save(root, &options);
    let (ok, detail, compared) = judge_demo_local(&run);
    report.numbers.demo_local = compared;
    report.check(9, ok, detail);
}

// ---- the run ------------------------------------------------------------------------------------

/// `cargo xtask bench daily`.
pub fn main(root: &Path, opts: &Options) -> ExitCode {
    let report = run(root, opts);
    let out = super::bench_dir(root).map(|d| d.join("daily.json"));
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
    if report.pass {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

fn print_summary(r: &Report) {
    println!("daily ({}):", r.world);
    for c in &r.checks {
        println!(
            "  [{}] {} {}: {}",
            if c.ok { "PASS" } else { "FAIL" },
            c.id,
            c.name,
            c.detail
        );
    }
    if let Some(e) = &r.error {
        println!("  error: {e}");
    }
    println!("daily: {}", if r.pass { "PASS" } else { "FAIL" });
}

fn run(root: &Path, opts: &Options) -> Report {
    let mut report = Report::new("bench-?");
    if let Err(e) = run_into(root, opts, &mut report) {
        report.error = Some(e);
    }
    report.finish();
    report
}

fn run_into(root: &Path, opts: &Options, report: &mut Report) -> Result<(), String> {
    if !opts.no_build {
        super::build_release(root)?;
    }
    let app: PathBuf = super::assemble_bundle(root)?;
    let bench = super::bench_dir(root)?;
    let world_stage = daily_world(opts, &app, &bench, report);
    // Check 9 is its own world's: it runs whatever became of this one.
    demo_local_check(root, opts, report);
    world_stage
}

#[cfg(test)]
mod tests {
    use super::*;

    const CANNED: &str = r#"{
      "command": "daily",
      "world": "bench-42-1",
      "checks": [
        { "id": 1, "name": "popups", "ok": true, "detail": "" },
        { "id": 2, "name": "download", "ok": true, "detail": "" },
        { "id": 3, "name": "dialog", "ok": true, "detail": "" },
        { "id": 4, "name": "find", "ok": true, "detail": "" },
        { "id": 5, "name": "bookmark", "ok": true, "detail": "" },
        { "id": 6, "name": "history", "ok": true, "detail": "" },
        { "id": 7, "name": "settings", "ok": true, "detail": "" },
        { "id": 8, "name": "icon", "ok": true, "detail": "" },
        { "id": 9, "name": "demo-local", "ok": true, "detail": "" }
      ],
      "numbers": { "find": [ { "index": 1, "total": 17 }, { "index": 2, "total": 17 } ],
                   "downloads": ["daily-report.txt", "daily-report (2).txt"] },
      "pass": true,
      "error": null,
      "notes": []
    }"#;

    #[test]
    fn daily_report_shape() {
        let mut r: Report = serde_json::from_str(CANNED).unwrap();
        assert_eq!(r.checks.len(), 9);
        assert_eq!(
            r.numbers.downloads,
            ["daily-report.txt", "daily-report (2).txt"]
        );
        // Fields the canned report leaves out take their defaults.
        assert!(r.numbers.demo_local.is_empty());
        r.finish();
        assert!(r.pass);
        // It writes back as the same shape.
        let text = serde_json::to_string(&r).unwrap();
        let again: Report = serde_json::from_str(&text).unwrap();
        assert_eq!(again, r);
        // The keys a reader of `target/bench/daily.json` relies on.
        let v: Value = serde_json::from_str(&text).unwrap();
        for key in [
            "command", "world", "checks", "numbers", "pass", "error", "notes",
        ] {
            assert!(v.get(key).is_some(), "no `{key}` in {text}");
        }
        assert_eq!(v["command"], "daily");
        for c in v["checks"].as_array().unwrap() {
            for key in ["id", "name", "ok", "detail"] {
                assert!(c.get(key).is_some(), "no `{key}` in a check: {c}");
            }
        }
        // One failed check fails the report; a missing one is filled in as failed.
        r.check(5, false, "bookmark.add: surface-denied");
        r.checks.retain(|c| c.id != 8);
        r.finish();
        assert!(!r.pass);
        assert_eq!(
            r.checks.iter().map(|c| c.id).collect::<Vec<_>>(),
            [1, 2, 3, 4, 5, 6, 7, 8, 9]
        );
        assert!(r.checks[7].detail.starts_with("not run"));
        assert!(!r.checks[7].ok);
        // A run that stopped early fails every check it did not reach, and says why.
        let mut r = Report::new("bench-42-1");
        r.error = Some("no window.probe answer".to_owned());
        r.finish();
        assert!(!r.pass);
        assert_eq!(r.checks.len(), CHECKS.len());
        assert!(
            r.checks
                .iter()
                .all(|c| !c.ok && c.detail.contains("no window.probe answer"))
        );
        // Nine checks, numbered as the plan numbers them, each named.
        assert_eq!(
            CHECKS.iter().map(|(i, _)| *i).collect::<Vec<_>>(),
            [1, 2, 3, 4, 5, 6, 7, 8, 9]
        );
        assert!(CHECKS.iter().all(|(_, n)| !n.is_empty()));
        // All nine passing, with an error recorded, is still a fail.
        let mut r: Report = serde_json::from_str(CANNED).unwrap();
        r.error = Some("the world could not be removed".to_owned());
        r.finish();
        assert!(!r.pass);
    }

    fn probe() -> Value {
        json!({
            "selected": 1,
            "tabs": [
                { "id": 1, "url": "http://127.0.0.1:9/page-b.html", "blocked": 0, "dialogs": [], "icon": true },
                { "id": 2, "url": "http://127.0.0.1:9/popup.html?mode=click", "blocked": 2, "dialogs": ["alert", "confirm"], "icon": false },
                { "id": 3, "url": "http://127.0.0.1:9/page-a.html?popup=link", "blocked": 0, "dialogs": [], "icon": false }
            ],
            "downloads": [
                { "id": 2, "name": "daily-report (2).txt", "state": "finished" },
                { "id": 1, "name": "daily-report.txt", "state": "finished" }
            ]
        })
    }

    #[test]
    fn a_probe_is_read() {
        let p = probe();
        assert_eq!(blocked_of(&p, 2), 2);
        assert_eq!(blocked_of(&p, 1), 0);
        assert_eq!(blocked_of(&p, 99), 0);
        assert_eq!(dialogs_of(&p, 2), ["alert", "confirm"]);
        assert!(dialogs_of(&p, 1).is_empty());
        assert!(icon_of(&p, 1) && !icon_of(&p, 2) && !icon_of(&p, 99));
        assert_eq!(selected_of(&p), Some(1));
        assert_eq!(tab_ids(&p), BTreeSet::from([1, 2, 3]));
        // A new tab is one the earlier probe did not have, at the address.
        let before = BTreeSet::from([1, 2]);
        assert_eq!(new_tab_with(&p, &before, "popup=link"), Some(3));
        assert_eq!(new_tab_with(&p, &before, "popup=onload"), None);
        assert_eq!(
            new_tab_with(&p, &BTreeSet::from([1, 2, 3]), "popup=link"),
            None
        );
        // Oldest first.
        assert_eq!(
            downloads_of(&p),
            [
                ("daily-report.txt".to_owned(), "finished".to_owned()),
                ("daily-report (2).txt".to_owned(), "finished".to_owned())
            ]
        );
        assert_eq!(
            url_of(&p, 3).as_deref(),
            Some("http://127.0.0.1:9/page-a.html?popup=link")
        );
    }

    #[test]
    fn suggest_lines_are_told_apart_by_kind_and_page() {
        let answer = json!([
            { "type": "url", "url": "http://127.0.0.1:9/form.html", "title": "Fixture form", "inline": false },
            { "type": "bookmark", "url": "http://127.0.0.1:9/article.html", "title": "Daily Article Fixture" },
            { "type": "openTab", "id": 4, "title": "Fixture form" },
            { "type": "search", "query": "form.html" }
        ]);
        assert_eq!(suggest_lines(&answer, "url", "/form.html").len(), 1);
        assert_eq!(suggest_lines(&answer, "bookmark", "/article.html").len(), 1);
        // A bookmark is not a history line, and another page is not this one.
        assert!(suggest_lines(&answer, "url", "/article.html").is_empty());
        assert!(suggest_lines(&answer, "bookmark", "/form.html").is_empty());
        assert!(suggest_lines(&json!([]), "url", "/").is_empty());
        assert!(suggest_lines(&json!(null), "url", "/").is_empty());
    }

    #[test]
    fn find_wants_one_then_two_of_seventeen() {
        let a = |index: u64, total: u64, capped: bool| json!({ "index": index, "total": total, "capped": capped });
        assert!(judge_find(&a(1, 17, false), &a(2, 17, false)).0);
        // Each way it can be wrong.
        assert!(!judge_find(&a(1, 16, false), &a(2, 16, false)).0);
        assert!(!judge_find(&a(1, 18, false), &a(2, 18, false)).0);
        assert!(!judge_find(&a(0, 0, false), &a(0, 0, false)).0);
        assert!(!judge_find(&a(1, 17, false), &a(1, 17, false)).0);
        assert!(!judge_find(&a(2, 17, false), &a(3, 17, false)).0);
        assert!(!judge_find(&a(1, 17, true), &a(2, 17, true)).0);
        assert!(!judge_find(&json!({}), &json!(null)).0);
    }

    #[test]
    fn a_refused_hook_says_so() {
        let said =
            "bookmark.add: surface-denied: `bookmark.add` is not available on the script surface";
        let r = refused("bookmark.add", said);
        assert!(
            r.contains("refused to a script") && r.contains("surface-denied"),
            "{r}"
        );
        let r = refused(
            "bookmark.add",
            "bookmark.add: unavailable: nothing from this tab is kept",
        );
        assert!(r.starts_with("bookmark.add failed"), "{r}");
    }

    fn history_run(cleared: Result<Value, String>) -> HistoryRun {
        HistoryRun {
            offered: Some(
                json!({ "type": "url", "url": "http://127.0.0.1:9/form.html", "title": "Fixture form" }),
            ),
            answer: json!([]),
            cleared,
            after_clear: Some(0),
        }
    }

    fn disk(engine: &str, pages: &[&str]) -> Disk {
        Disk {
            when: "after the relaunch".to_owned(),
            search_engine: engine.to_owned(),
            history_pages: pages.iter().map(|p| (*p).to_owned()).collect(),
            bookmarks: Vec::new(),
        }
    }

    #[test]
    fn history_passes_only_when_cleared_and_still_cleared_after_a_relaunch() {
        let ok = history_run(Ok(json!({ "removed": 1 })));
        let empty = disk("duckduckgo", &["127.0.0.1:9/page-b.html"]);
        assert!(judge_history(&ok, Some(0), Some(&empty)).0);
        // The page comes back after the relaunch, or is still in the store.
        assert!(!judge_history(&ok, Some(1), Some(&empty)).0);
        assert!(!judge_history(&ok, Some(0), Some(&disk("x", &["127.0.0.1:9/form.html"]))).0);
        // No relaunch, no store: not proven.
        assert!(!judge_history(&ok, None, Some(&empty)).0);
        assert!(!judge_history(&ok, Some(0), None).0);
        // The clear left it in the suggestions.
        let mut still = history_run(Ok(json!({ "removed": 0 })));
        still.after_clear = Some(1);
        assert!(!judge_history(&still, Some(0), Some(&empty)).0);
        // It was never offered, or offered with no title.
        let mut unseen = history_run(Ok(json!({ "removed": 1 })));
        unseen.offered = None;
        assert!(!judge_history(&unseen, Some(0), Some(&empty)).0);
        let mut untitled = history_run(Ok(json!({ "removed": 1 })));
        untitled.offered =
            Some(json!({ "type": "url", "url": "http://127.0.0.1:9/form.html", "title": "" }));
        assert!(!judge_history(&untitled, Some(0), Some(&empty)).0);
        // A refused clear fails, with the engine's word for it.
        let refused = history_run(Err("history.clear: surface-denied: no".to_owned()));
        let (pass, why) = judge_history(&refused, Some(0), Some(&empty));
        assert!(!pass && why.contains("surface-denied"), "{why}");
    }

    #[test]
    fn settings_pass_only_when_the_store_holds_the_engine_twice() {
        let kagi = |when: &str| Disk {
            when: when.to_owned(),
            search_engine: "kagi".to_owned(),
            ..Disk::default()
        };
        let both = [kagi("after the first quit"), kagi("after the relaunch")];
        assert!(judge_settings(&Ok(json!(null)), &both, "kagi").0);
        // The default came back after the relaunch.
        let lost = [kagi("after the first quit"), disk("duckduckgo", &[])];
        assert!(!judge_settings(&Ok(json!(null)), &lost, "kagi").0);
        // The relaunch never read the store.
        assert!(!judge_settings(&Ok(json!(null)), &both[..1], "kagi").0);
        // The set was refused: it fails, whatever the store holds.
        let (pass, why) = judge_settings(
            &Err("settings.set: surface-denied: no".to_owned()),
            &both,
            "kagi",
        );
        assert!(!pass && why.contains("refused to a script"), "{why}");
    }

    fn demo(pass_all: bool) -> demo_local::Report {
        let mut r = demo_local::Report::new("bench-1");
        for (id, _) in demo_local::CHECKS {
            r.check(id, pass_all || (id != 2 && id != 7), "");
        }
        r.check(2, false, "372 ms");
        r.check(7, false, "75.9 MB");
        r.numbers.cold_start_ms = Some(372);
        r.numbers.own_mb = Some(75.9);
        r.numbers.total_mb = Some(132.2);
        r.numbers.idle_cpu_percent = Some(0.074);
        r.finish();
        r
    }

    #[test]
    fn demo_local_passes_with_p2s_numbers_and_over_budget_two_and_seven() {
        let (ok, detail, compared) = judge_demo_local(&demo(false));
        assert!(ok, "{detail}");
        assert_eq!(compared.len(), 4);
        assert!(compared.iter().all(|c| c.ok));
        assert_eq!(compared[0].name, "cold_start_ms");
        assert_eq!(compared[0].change_percent, Some(0.0));
        // Checks 2 and 7 are reported, not judged.
        assert!(detail.contains("over budget"), "{detail}");
    }

    #[test]
    fn a_regression_over_five_percent_fails_and_exactly_five_does_not() {
        let mut r = demo(false);
        // 372 * 1.05 = 390.6: 390 ms is within, 391 ms is not.
        r.numbers.cold_start_ms = Some(390);
        assert!(judge_demo_local(&r).0);
        r.numbers.cold_start_ms = Some(391);
        let (ok, detail, compared) = judge_demo_local(&r);
        assert!(
            !ok && detail.contains("cold_start_ms regressed"),
            "{detail}"
        );
        assert!(!compared[0].ok && compared[0].limit > 390.0 && compared[0].limit < 391.0);
        // Each of the others, over by a little.
        for (field, over) in [
            ("own_mb", 79.8),
            ("total_mb", 138.9),
            ("idle_cpu_percent", 0.0778),
        ] {
            let mut r = demo(false);
            match field {
                "own_mb" => r.numbers.own_mb = Some(over),
                "total_mb" => r.numbers.total_mb = Some(over),
                _ => r.numbers.idle_cpu_percent = Some(over),
            }
            let (ok, detail, _) = judge_demo_local(&r);
            assert!(
                !ok && detail.contains(&format!("{field} regressed")),
                "{field}: {detail}"
            );
        }
        // Better than P2 is fine; a number that was not read is not within.
        let mut r = demo(false);
        r.numbers.own_mb = Some(60.0);
        assert!(judge_demo_local(&r).0);
        r.numbers.own_mb = None;
        let (ok, detail, _) = judge_demo_local(&r);
        assert!(!ok && detail.contains("own_mb regressed"), "{detail}");
    }

    #[test]
    fn one_of_the_six_failing_fails_check_nine() {
        for id in DEMO_LOCAL_CHECKS {
            let mut r = demo(false);
            r.check(id, false, "boom");
            let (ok, detail, _) = judge_demo_local(&r);
            assert!(
                !ok && detail.contains(&format!("demo-local check {id} did not pass")),
                "{detail}"
            );
        }
        // A precheck that failed, or a run that stopped early.
        let mut r = demo(false);
        r.prechecks.push(demo_local::Check {
            id: 0,
            name: "wk".to_owned(),
            pass: false,
            detail: String::new(),
        });
        assert!(!judge_demo_local(&r).0);
        let mut r = demo(false);
        r.error = Some("no app".to_owned());
        assert!(!judge_demo_local(&r).0);
        // 2 and 7 passing is fine too.
        assert!(judge_demo_local(&demo(true)).0);
    }

    #[test]
    fn p2_numbers_are_the_devlogs() {
        let devlog =
            std::fs::read_to_string(crate::repo_root().join("log/devlog/2026-11-07-p2-demo.md"))
                .unwrap();
        // The table of the P2 entry holds each number the constants carry.
        for needle in ["372 ms", "75.9 MB", "132.2 MB", "0.074 %"] {
            assert!(
                devlog.contains(needle),
                "the P2 entry no longer says {needle}"
            );
        }
        assert_eq!(
            P2.iter().map(|(n, _)| *n).collect::<Vec<_>>(),
            ["cold_start_ms", "own_mb", "total_mb", "idle_cpu_percent"]
        );
        assert!((REGRESSION_LIMIT_PERCENT - 5.0).abs() < 1e-12);
    }

    /// The world's own folder and fixture names are what the run's detail says; the nine checks
    /// name the commands the plan names.
    #[test]
    fn the_hooks_are_the_plans() {
        let names: String = CHECKS.iter().map(|(_, n)| *n).collect::<Vec<_>>().join("|");
        for word in [
            "target=_blank",
            "window.open",
            "download",
            "alert",
            "17",
            "field.suggest",
            "history.clear",
            "settings.set",
            "icon",
            "demo-local",
        ] {
            assert!(names.contains(word), "no check names {word}");
        }
        assert_eq!(SETTING, ("search_engine", "kagi"));
    }
}
