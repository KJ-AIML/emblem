//! `FakeStopwatch`: a `Stopwatch` with no clock, for tests: its budgets are spent after a number of
//! questions, never by time, and it records the limits it was asked for.

use std::cell::Cell;
use std::sync::Mutex;

use emblem_domain::reader::Budget;
use emblem_engine::Stopwatch;

/// Budgets that are not spent for their first `checks` questions and spent after (`checks` of
/// `usize::MAX` is never). `limits` has the `limit_ms` of every budget handed out, in order.
#[derive(Debug)]
pub struct FakeStopwatch {
    checks: usize,
    limits: Mutex<Vec<u64>>,
}

impl FakeStopwatch {
    /// A stopwatch whose budgets are spent after `checks` questions.
    pub fn after(checks: usize) -> FakeStopwatch {
        FakeStopwatch {
            checks,
            limits: Mutex::new(Vec::new()),
        }
    }

    /// The limits asked for so far, in milliseconds.
    pub fn limits(&self) -> Vec<u64> {
        self.limits.lock().map(|l| l.clone()).unwrap_or_default()
    }
}

/// One budget: how many questions it has left before it is spent.
#[derive(Debug)]
struct Counted(Cell<usize>);

impl Budget for Counted {
    fn spent(&self) -> bool {
        match self.0.get() {
            0 => true,
            usize::MAX => false,
            n => {
                self.0.set(n - 1);
                false
            }
        }
    }
}

impl Stopwatch for FakeStopwatch {
    fn start(&self, limit_ms: u64) -> Box<dyn Budget> {
        if let Ok(mut limits) = self.limits.lock() {
            limits.push(limit_ms);
        }
        Box::new(Counted(Cell::new(self.checks)))
    }
}
