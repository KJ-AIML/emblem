//! The numbers Emblem is built to stay under (ADR-001). Benches and tests read them from here, so
//! a number lives in one place.

/// What Emblem promises to stay under. Memory is in megabytes, time in milliseconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Budgets {
    /// Emblem's own process, web content processes not counted.
    pub own_process_mb: u32,
    /// CPU use of an idle browser, in percent. The budget is 0: a run passes when the mean over
    /// 30 s measures under 0.5.
    pub idle_cpu_percent: u32,
    /// From launch to a usable window.
    pub cold_start_ms: u32,
    /// From the new-tab command to a tab on screen (a warm spare web view is taken).
    pub new_tab_ms: u32,
    /// The installed app bundle. Megabytes of 2^20 bytes, as `bench::measure::MB` in xtask counts
    /// them (about 4.9% more bytes than the decimal megabyte the Finder shows).
    pub app_size_mb: u32,
}

impl Budgets {
    pub const DEFAULT: Budgets = Budgets {
        own_process_mb: 60,
        idle_cpu_percent: 0,
        cold_start_ms: 200,
        new_tab_ms: 10,
        app_size_mb: 20,
    };
}

impl Default for Budgets {
    fn default() -> Self {
        Self::DEFAULT
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_budgets_match_design() {
        let b = Budgets::DEFAULT;
        assert_eq!(b.own_process_mb, 60);
        assert_eq!(b.idle_cpu_percent, 0);
        assert_eq!(b.cold_start_ms, 200);
        assert_eq!(b.new_tab_ms, 10);
        assert_eq!(b.app_size_mb, 20);
    }
}
