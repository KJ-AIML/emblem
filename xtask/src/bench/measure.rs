//! What a browser costs, measured the ADR-001 §6 way ("How it's measured").
//!
//! - **Memory is `phys_footprint`** (Activity Monitor's "Memory"), from `proc_pid_rusage`.
//! - **Own** is the app's process only. **Total** adds every process macOS holds the app
//!   responsible for (`responsible_children`): its WebContent, GPU and Networking processes.
//! - **CPU** is the delta of user + system CPU time (`proc_pid_rusage`) over a window of wall
//!   time, divided by that wall time: 30 s by the budget.
//!
//! The OS calls sit behind [`ProcSource`], so the sums are tested with a fake.

use std::time::{Duration, Instant};

use emblem_blueprint::Budgets;
use serde::{Deserialize, Serialize};

/// One megabyte as `footprint(1)` and Activity Monitor count it: 2^20 bytes.
pub const MB: u64 = 1024 * 1024;

/// The name WebKit's page processes have (`proc_name`).
pub const WEB_CONTENT: &str = "com.apple.WebKit.WebContent";

/// `Budgets::idle_cpu_percent` is 0, and an idle run passes when it measures under this, in
/// percent of one core (the budget's own doc: "the mean over 30 s measures under 0.5").
pub const IDLE_CPU_BELOW: f64 = 0.5;

/// The idle-CPU window of the budget.
pub const CPU_WINDOW: Duration = Duration::from_secs(30);

/// What the bench reads about processes. `System` is the real one.
pub trait ProcSource {
    /// `phys_footprint` in bytes.
    fn footprint(&self, pid: i32) -> Result<u64, String>;
    /// Every pid the OS holds `pid` responsible for, `pid` itself left out.
    fn children(&self, pid: i32) -> Result<Vec<i32>, String>;
    /// The short process name, `None` once it has gone.
    fn name(&self, pid: i32) -> Option<String>;
    /// User + system CPU time used so far, in nanoseconds.
    fn cpu_ns(&self, pid: i32) -> Result<u64, String>;
}

/// The machine's processes (`emblem_sys_mac::proc`).
#[derive(Debug, Clone, Copy, Default)]
pub struct System;

impl ProcSource for System {
    fn footprint(&self, pid: i32) -> Result<u64, String> {
        emblem_sys_mac::proc::footprint_bytes(pid).map_err(|e| format!("pid {pid}: {e}"))
    }

    fn children(&self, pid: i32) -> Result<Vec<i32>, String> {
        emblem_sys_mac::proc::responsible_children(pid).map_err(|e| format!("pid {pid}: {e}"))
    }

    fn name(&self, pid: i32) -> Option<String> {
        emblem_sys_mac::proc::process_name(pid)
    }

    fn cpu_ns(&self, pid: i32) -> Result<u64, String> {
        emblem_sys_mac::proc::cpu_time_ns(pid).map_err(|e| format!("pid {pid}: {e}"))
    }
}

/// One process the app is responsible for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Child {
    pub pid: i32,
    pub name: String,
    pub bytes: u64,
}

/// The memory of an app and of what it is responsible for, at one moment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Memory {
    pub own_bytes: u64,
    /// `own_bytes` plus every child's footprint.
    pub total_bytes: u64,
    pub children: Vec<Child>,
}

impl Memory {
    /// How many children have this name.
    pub fn count_named(&self, name: &str) -> usize {
        self.children.iter().filter(|c| c.name == name).count()
    }
}

/// `measure::sample`: the memory, then the CPU over the window.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Sample {
    pub own_bytes: u64,
    pub total_bytes: u64,
    /// The app's own process, percent of one core, over the window.
    pub cpu_percent: f64,
    /// The app and the children that were there at the start and still are at the end.
    pub total_cpu_percent: f64,
    pub window_ms: u64,
    pub children: Vec<Child>,
}

/// The app's memory now. A child that is gone before its footprint is read is left out (a page
/// process can quit between the list and the read).
pub fn memory(src: &dyn ProcSource, pid: i32) -> Result<Memory, String> {
    let own_bytes = src.footprint(pid)?;
    let mut children = Vec::new();
    for child in src.children(pid)? {
        let (Ok(bytes), Some(name)) = (src.footprint(child), src.name(child)) else {
            continue;
        };
        children.push(Child {
            pid: child,
            name,
            bytes,
        });
    }
    children.sort_by(|a, b| a.name.cmp(&b.name).then(a.pid.cmp(&b.pid)));
    let total_bytes = children
        .iter()
        .fold(own_bytes, |sum, c| sum.saturating_add(c.bytes));
    Ok(Memory {
        own_bytes,
        total_bytes,
        children,
    })
}

/// CPU percent of one core: `used_ns` of CPU over `wall` of time.
pub fn percent(used_ns: u64, wall: Duration) -> f64 {
    let wall_ns = wall.as_nanos();
    if wall_ns == 0 {
        return 0.0;
    }
    // Both fit an f64 well enough for a percentage (2^53 ns is 104 days).
    let used = u64_f64(used_ns);
    let wall = u64_f64(u64::try_from(wall_ns).unwrap_or(u64::MAX));
    used / wall * 100.0
}

/// `n` as an `f64` (exact below 2^53, which every number here is).
pub fn u64_f64(n: u64) -> f64 {
    // `as` is denied: go through two exact u32 halves.
    let high = u32::try_from(n >> 32).unwrap_or(u32::MAX);
    let low = u32::try_from(n & 0xffff_ffff).unwrap_or(u32::MAX);
    f64::from(high) * 4_294_967_296.0 + f64::from(low)
}

/// Bytes in MB (2^20), as a number to print.
pub fn mb(bytes: u64) -> f64 {
    u64_f64(bytes) / u64_f64(MB)
}

/// `measure::sample(pid)`: the memory now, then the CPU over `window` (`wait` sleeps; the real
/// one is `std::thread::sleep`, and a test passes a fake that only moves its clock).
pub fn sample(
    src: &dyn ProcSource,
    pid: i32,
    window: Duration,
    wait: &mut dyn FnMut(Duration) -> Duration,
) -> Result<Sample, String> {
    let mem = memory(src, pid)?;
    let pids: Vec<i32> = std::iter::once(pid)
        .chain(mem.children.iter().map(|c| c.pid))
        .collect();
    let before: Vec<Option<u64>> = pids.iter().map(|p| src.cpu_ns(*p).ok()).collect();
    let wall = wait(window);
    let mut own_ns = 0_u64;
    let mut total_ns = 0_u64;
    for (p, start) in pids.iter().zip(before) {
        let (Some(start), Ok(end)) = (start, src.cpu_ns(*p)) else {
            if *p == pid {
                return Err(format!("pid {pid} went away during the CPU window"));
            }
            continue;
        };
        let used = end.saturating_sub(start);
        if *p == pid {
            own_ns = used;
        }
        total_ns = total_ns.saturating_add(used);
    }
    Ok(Sample {
        own_bytes: mem.own_bytes,
        total_bytes: mem.total_bytes,
        cpu_percent: percent(own_ns, wall),
        total_cpu_percent: percent(total_ns, wall),
        window_ms: u64::try_from(wall.as_millis()).unwrap_or(u64::MAX),
        children: mem.children,
    })
}

/// The real wait: sleeps `d` and answers the wall time that passed.
pub fn sleep_wall(d: Duration) -> Duration {
    let start = Instant::now();
    std::thread::sleep(d);
    start.elapsed()
}

/// Is the app's own footprint within `own_process_mb`?
pub fn own_within(own_bytes: u64, budgets: &Budgets) -> bool {
    own_bytes <= u64::from(budgets.own_process_mb).saturating_mul(MB)
}

/// Is the idle CPU under the budget's line (`IDLE_CPU_BELOW`)? `idle_cpu_percent` is 0, so it is
/// the measurement threshold that is compared.
pub fn idle_ok(cpu_percent: f64, budgets: &Budgets) -> bool {
    cpu_percent < f64::from(budgets.idle_cpu_percent) + IDLE_CPU_BELOW
}

/// Is a cold start within `cold_start_ms`?
pub fn cold_start_ok(ms: u64, budgets: &Budgets) -> bool {
    ms <= u64::from(budgets.cold_start_ms)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::collections::BTreeMap;

    /// A made-up machine: footprints, names, children and a CPU time that grows by `rate` ns per
    /// ns of fake wall time.
    struct Fake {
        procs: BTreeMap<i32, (u64, &'static str, u64)>,
        children: Vec<i32>,
        now_ns: Cell<u64>,
    }

    impl ProcSource for Fake {
        fn footprint(&self, pid: i32) -> Result<u64, String> {
            self.procs
                .get(&pid)
                .map(|p| p.0)
                .ok_or_else(|| format!("no {pid}"))
        }
        fn children(&self, _: i32) -> Result<Vec<i32>, String> {
            Ok(self.children.clone())
        }
        fn name(&self, pid: i32) -> Option<String> {
            self.procs.get(&pid).map(|p| p.1.to_owned())
        }
        fn cpu_ns(&self, pid: i32) -> Result<u64, String> {
            // CPU time = rate (per mille of a core) × wall time / 1000.
            let rate = self.procs.get(&pid).ok_or("gone")?.2;
            Ok(self.now_ns.get() * rate / 1000)
        }
    }

    fn fake() -> Fake {
        Fake {
            procs: BTreeMap::from([
                (100, (50 * MB, "emblem", 2)),
                (201, (120 * MB, WEB_CONTENT, 10)),
                (202, (30 * MB, WEB_CONTENT, 0)),
                (203, (20 * MB, "com.apple.WebKit.Networking", 0)),
            ]),
            // 999 is in the list but gone before its footprint is read.
            children: vec![203, 201, 999, 202],
            now_ns: Cell::new(0),
        }
    }

    #[test]
    fn sample_sums_children() {
        let src = fake();
        let mem = memory(&src, 100).unwrap();
        assert_eq!(mem.own_bytes, 50 * MB);
        assert_eq!(mem.total_bytes, (50 + 120 + 30 + 20) * MB);
        assert_eq!(mem.children.len(), 3);
        assert_eq!(mem.count_named(WEB_CONTENT), 2);

        let mut wait = |d: Duration| {
            let ns = u64::try_from(d.as_nanos()).unwrap();
            src.now_ns.set(src.now_ns.get() + ns);
            d
        };
        let s = sample(&src, 100, CPU_WINDOW, &mut wait).unwrap();
        assert_eq!(s.own_bytes, 50 * MB);
        assert_eq!(s.total_bytes, 220 * MB);
        assert_eq!(s.window_ms, 30_000);
        // 2 per mille of a core is 0.2 %; with the busy page process 1.2 %.
        assert!((s.cpu_percent - 0.2).abs() < 1e-9, "{}", s.cpu_percent);
        assert!(
            (s.total_cpu_percent - 1.2).abs() < 1e-9,
            "{}",
            s.total_cpu_percent
        );
        // The app itself gone: an error, not a zero.
        assert!(memory(&src, 7).is_err());
    }

    #[test]
    fn budgets_compare() {
        let b = Budgets::DEFAULT;
        assert!(own_within(60 * MB, &b));
        assert!(!own_within(60 * MB + 1, &b));
        assert!(!own_within(84 * MB, &b));
        assert!(idle_ok(0.0, &b));
        assert!(idle_ok(0.49, &b));
        assert!(!idle_ok(0.5, &b));
        assert!(!idle_ok(3.0, &b));
        assert!(cold_start_ok(200, &b));
        assert!(!cold_start_ok(201, &b));
    }

    #[test]
    fn numbers_convert() {
        assert!((mb(84 * MB) - 84.0).abs() < 1e-12);
        assert!((percent(150_000_000, Duration::from_secs(30)) - 0.5).abs() < 1e-12);
        assert!((percent(1, Duration::ZERO)).abs() < 1e-12);
        assert!((u64_f64(1 << 40) - 1_099_511_627_776.0).abs() < 1e-3);
    }
}
